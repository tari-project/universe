// Copyright 2025. The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use crate::wallet::minotari_wallet::wallet_network;
use anyhow::{Context, anyhow};
use log::{info, warn};
use minotari_wallet::{
    db::SqlitePool,
    transactions::{
        input_selector::map_change_required_error,
        manager::{FinalizedSend, TransactionSender},
        one_sided_transaction::Recipient,
    },
};
use std::str::FromStr;
use tari_common_types::tari_address::TariAddress;
use tari_transaction_components::{
    TransactionBuilderError,
    consensus::ConsensusManager,
    key_manager::KeyManager,
    offline_signing::{
        ConfirmationMode, PayloadKeyPolicy, PayloadSummary,
        models::{PrepareOneSidedTransactionForSigningResult, SignedOneSidedTransactionResult},
        present_payload_summary, sign_locked_transaction,
    },
    tari_amount::MicroMinotari,
};

use crate::credential_manager::CredentialManager;
use crate::utils::address_utils::validate_send_destination;
use crate::wallet::minotari_wallet::base_node_http_url;
use tari_common_types::tari_address::TariAddressFeatures;

pub(crate) const CONFIRMATION_WINDOW: u64 = 3;
/// Fee rate, in µT per gram, for every send and burn this wallet makes.
pub(crate) const SEND_FEE_PER_GRAM: u64 = 5;
/// Duration in seconds that UTXOs are locked after transaction creation.
///
/// The lock only has to outlive signing and broadcasting, which run back to back with
/// no user interaction (the PIN is collected before the transaction is created). Once
/// the reservation is claimed for broadcast the unlocker leaves it alone, so a short
/// window never frees the inputs of a transaction that is on the network — it only
/// bounds how long a send that died mid-flight keeps the funds unspendable.
pub(crate) const UTXO_LOCK_DURATION_SECS: u64 = 300;

/// Parse and validate a one-sided L1 destination address the way the send validation does.
///
/// `FromStr` accepts emoji, base58 and hex, matching
/// [`crate::utils::address_utils::verify_tari_address`], and
/// [`validate_send_destination`] enforces `ONE_SIDED` support, a dual view+spend key pair
/// without identity points, and an embedded payment ID that fits the recipient and change
/// memos before any consent gate, PIN prompt, or UTXO lock runs.
pub fn parse_destination_address(address: &str) -> Result<TariAddress, anyhow::Error> {
    let destination_address = TariAddress::from_str(address)
        .map_err(|e| anyhow!("Invalid destination address: {}", e))?;
    let expected_network = wallet_network();
    if destination_address.network() != expected_network {
        return Err(anyhow!(
            "Destination address is for network {:?}, but the wallet is on {:?}",
            destination_address.network(),
            expected_network
        ));
    }
    validate_send_destination(&destination_address, TariAddressFeatures::ONE_SIDED)
        .map_err(|e| anyhow!("Invalid destination address: {e}"))?;
    Ok(destination_address)
}

pub struct TransactionManager {
    transaction_sender: TransactionSender,
}

impl TransactionManager {
    pub async fn new(pool: SqlitePool, sender_address: String) -> Result<Self, anyhow::Error> {
        let network = wallet_network();
        let mut transaction_sender = TransactionSender::new(
            pool,
            sender_address,
            CredentialManager::minotari_db_password().await?,
            network,
            CONFIRMATION_WINDOW,
        )?;
        transaction_sender.fee_per_gram = MicroMinotari::from(SEND_FEE_PER_GRAM);

        Ok(Self { transaction_sender })
    }

    pub async fn create_one_sided_transaction(
        &mut self,
        recipient: Recipient,
    ) -> Result<PrepareOneSidedTransactionForSigningResult, anyhow::Error> {
        let idempotency_key = uuid::Uuid::new_v4().to_string();
        let seconds_to_lock = UTXO_LOCK_DURATION_SECS;

        let prepared_one_sided_transaction = self
            .transaction_sender
            .start_new_transaction(idempotency_key, recipient, seconds_to_lock)
            .context("Failed to create unsigned transaction")?;

        Ok(prepared_one_sided_transaction)
    }

    /// Sign with a key manager the caller already holds.
    ///
    /// Building the key manager is what raises the PIN prompt, and it must happen before
    /// [`Self::create_one_sided_transaction`] locks any UTXOs: signing here cannot be
    /// aborted by the user, so nothing stays locked after a cancelled send.
    pub async fn sign_one_sided_transaction(
        &self,
        key_manager: &KeyManager,
        unsigned_tx: PrepareOneSidedTransactionForSigningResult,
    ) -> Result<SignedOneSidedTransactionResult, anyhow::Error> {
        info!("Signing one-sided transaction...");
        let network = wallet_network();
        let rules = ConsensusManager::builder(network).build();

        // The user approved this send at the send gate, and the payload was built here
        // from our own database, so there's nothing more to confirm. The summary this
        // logs carries the recipient and amount; the log config keeps that target quiet.
        let summary = PayloadSummary::from_one_sided(unsigned_tx);
        let confirmation = present_payload_summary(
            &summary,
            ConfirmationMode::NonInteractive,
            &mut std::io::sink(),
            &mut std::io::empty(),
        )?;
        let signed_transaction = sign_locked_transaction(
            key_manager,
            rules.consensus_constants(0).clone(),
            network,
            summary.confirm(confirmation)?,
            &PayloadKeyPolicy::default(),
        )
        .map_err(sign_error)?;

        Ok(signed_transaction)
    }

    pub async fn finalize_one_sided_transaction(
        &mut self,
        signed_transaction: SignedOneSidedTransactionResult,
    ) -> Result<FinalizedSend, anyhow::Error> {
        info!("Finalizing one-sided transaction...");
        let sent = self
            .transaction_sender
            .finalize_transaction_and_broadcast(signed_transaction, base_node_http_url().await?)
            .await?;
        // Recorded either way; the post-scan monitor rebroadcasts it until it is mined.
        if !sent.accepted_by_node {
            warn!(
                "The node has not accepted the send yet: {}",
                sent.node_reason.as_deref().unwrap_or_default()
            );
        }

        Ok(sent)
    }
}

/// A signing failure, with the builder's refusal to build without a change output
/// turned into the library's typed `ChangeNotAffordable`.
fn sign_error(error: TransactionBuilderError) -> anyhow::Error {
    map_change_required_error(error).context("Failed to sign one-sided transaction")
}

#[cfg(test)]
mod tests {
    use super::{parse_destination_address, sign_error};
    use minotari_wallet::transactions::{
        input_selector::UtxoSelectionError, one_sided_transaction::Recipient,
    };
    use std::str::FromStr;
    use tari_common_types::tari_address::TariAddress;
    use tari_transaction_components::{TransactionBuilderError, tari_amount::MicroMinotari};

    // Same Esmeralda fixtures as the send validation tests in
    // `crate::utils::address_utils`, which is the parser this one has to agree with.
    const ESME_ONE_SIDED_ADDRESS: &str = "f25eNHz2YnBVKHaqNuacGyDFB321RwwCnTr4vb2SjQCgDZVXyNNthc7zftQKRDu6evLjvSUD8W5akpPMdhS4HQ9kF3g";
    const ESME_ONE_SIDED_EMOJI_ADDRESS: &str = "🍗📟😇🦀🚽💈🎠🍚🦂🌕🎩💨👂🏰📜👞🎵🐬🐚💄🚨🔋🐀🐯💻👗🐊👠🦀🐝🚦🍌🎋🎼🍗🎮🎉👗🐮🎨👾🔧🤖💋🐾💨🎃🍀🦂🐀🐬🔱🥝👕🎳⏰🎃🐉💍🙈🍉🔱🎣🐢👒🍊💦";
    const NEXTNET_ONE_SIDED_ADDRESS: &str = "32FZ9MmtkbcxNwF1Qia1RykS2i3ycaJC5er32xaFi1fpkNKjKvVo6VFPKjoigSME76EmsaDPZLXu2e3ivp5MWSU54j1";
    const MAINNET_MEXC_DEPOSIT_ADDRESS: &str = "165DUuzQoKG9BaBqprN3ZmsMRfvGHMwNwCpehJUqGoGLsSDtB535XA3PPzfRZhu2uYM9xfT8JsKoXEquWMr6XVwKK46oQHdBBjJg3sveDnoiE4cr2HBSyGx8qdxRoUEsbKsZD9f";
    const LOCALNET_DEPOSIT_ADDRESS: &str = "H6BhBUPxTJWtZVxhbExYLz623LRHXLKSaaVYZWXK2Yvn5jP4nufiUQzKo6fgHp2t3VuY6PiGGPubmynEDzxyXDXjAXPedBhZFgJT4dAVXEW1re";

    /// MEXC's deposit addresses embed a 32-byte binary reference. The wallet library sends
    /// those exact bytes, in place of any Message, so a send to one must not be refused.
    #[test]
    fn a_binary_address_payment_id_is_sent_as_its_bytes() {
        let mexc = TariAddress::from_str(MAINNET_MEXC_DEPOSIT_ADDRESS).unwrap();
        let embedded = mexc.get_memo_field_payment_id_bytes();
        assert_eq!(embedded.len(), 32);
        assert!(String::from_utf8(embedded.clone()).is_err());

        let recipient = Recipient {
            address: mexc,
            amount: 1_000.into(),
            payment_id: Some("typed".to_string()),
        };
        assert_eq!(recipient.payment_id_bytes(), Some(embedded));

        let localnet = Recipient {
            address: TariAddress::from_str(LOCALNET_DEPOSIT_ADDRESS).unwrap(),
            amount: 1_000.into(),
            payment_id: None,
        };
        assert_eq!(
            localnet.payment_id_bytes(),
            Some(b"PW-DEPOSIT-123".to_vec())
        );
    }

    #[test]
    fn accepts_the_address_forms_send_validation_accepts() {
        // Base58 and emoji are the same address; parsing base58 only rejected sends the
        // UI had already validated.
        assert!(parse_destination_address(ESME_ONE_SIDED_ADDRESS).is_ok());
        assert!(parse_destination_address(ESME_ONE_SIDED_EMOJI_ADDRESS).is_ok());
        assert!(parse_destination_address(NEXTNET_ONE_SIDED_ADDRESS).is_err());
        assert!(parse_destination_address("not an address").is_err());
    }

    #[test]
    fn signing_without_room_for_change_reads_as_the_change_error() {
        let error = sign_error(TransactionBuilderError::OfflineTransactionRequiresChange {
            remainder: MicroMinotari(40),
            change_fee: MicroMinotari(100),
        });
        assert!(
            matches!(
                error.downcast_ref::<UtxoSelectionError>(),
                Some(UtxoSelectionError::ChangeNotAffordable { .. })
            ),
            "{error:#}"
        );
    }

    #[test]
    fn rejects_interactive_only_single_key_and_identity_key_destinations() {
        use crate::wallet::send_gate::{TransactionError, resolve_effective_payment_id};
        use tari_common::configuration::Network;
        use tari_common_types::{
            tari_address::TariAddressFeatures,
            types::{CompressedPublicKey, PrivateKey},
        };

        let view_key = CompressedPublicKey::from_secret_key(&PrivateKey::from(17u64));
        let spend_key = CompressedPublicKey::from_secret_key(&PrivateKey::from(19u64));
        let identity = CompressedPublicKey::default();

        let valid_dual = TariAddress::new_dual_address(
            view_key.clone(),
            spend_key.clone(),
            Network::Esmeralda,
            TariAddressFeatures::create_interactive_and_one_sided(),
            None,
        )
        .expect("dual address");
        for encoded in [
            valid_dual.to_base58(),
            valid_dual.to_emoji_string(),
            valid_dual.to_hex(),
        ] {
            assert!(parse_destination_address(&encoded).is_ok());
            assert!(resolve_effective_payment_id(&encoded, None).is_ok());
        }

        let interactive_only = TariAddress::new_dual_address(
            view_key.clone(),
            spend_key.clone(),
            Network::Esmeralda,
            TariAddressFeatures::create_interactive_only(),
            None,
        )
        .expect("interactive-only dual address");
        let single_one_sided = TariAddress::new_single_address(
            spend_key.clone(),
            Network::Esmeralda,
            TariAddressFeatures::create_one_sided_only(),
        )
        .expect("single one-sided address");
        let single_interactive = TariAddress::new_single_address_with_interactive_only(
            spend_key.clone(),
            Network::Esmeralda,
        )
        .expect("single interactive address");
        let identity_view = TariAddress::new_dual_address(
            identity.clone(),
            spend_key,
            Network::Esmeralda,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .expect("identity-view dual address");
        let identity_spend = TariAddress::new_dual_address(
            view_key,
            identity,
            Network::Esmeralda,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .expect("identity-spend dual address");

        for invalid in [
            interactive_only,
            single_one_sided,
            single_interactive,
            identity_view,
            identity_spend,
        ] {
            for encoded in [
                invalid.to_base58(),
                invalid.to_emoji_string(),
                invalid.to_hex(),
            ] {
                assert!(
                    parse_destination_address(&encoded).is_err(),
                    "unsendable destination must be rejected before UTXO lock: {invalid:?}"
                );
                assert!(matches!(
                    resolve_effective_payment_id(&encoded, None),
                    Err(TransactionError::InvalidAddress(_))
                ));
            }
        }
    }

    #[test]
    fn enforces_exact_embedded_payment_id_memo_boundary() {
        use crate::wallet::send_gate::{TransactionError, resolve_effective_payment_id};
        use minotari_wallet::transactions::fee_estimator::one_sided_output_sizes;
        use tari_common::configuration::Network;
        use tari_common_types::{
            tari_address::TariAddressFeatures,
            types::{CompressedPublicKey, PrivateKey},
        };

        let base_dual = TariAddress::new_dual_address(
            CompressedPublicKey::from_secret_key(&PrivateKey::from(23u64)),
            CompressedPublicKey::from_secret_key(&PrivateKey::from(29u64)),
            Network::Esmeralda,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .expect("dual address");
        let longest_fitting = (1..=256usize)
            .rev()
            .find(|&len| {
                let candidate = base_dual
                    .clone()
                    .with_memo_field_payment_id(vec![0x5a; len])
                    .expect("payment id");
                one_sided_output_sizes(
                    &[Recipient {
                        address: candidate,
                        amount: MicroMinotari(1_000),
                        payment_id: None,
                    }],
                    Network::Esmeralda,
                )
                .is_ok()
            })
            .expect("some embedded payment id fits");

        let max_valid_deposit = base_dual
            .clone()
            .with_memo_field_payment_id(vec![0x5a; longest_fitting])
            .expect("max fitting deposit address");
        for encoded in [
            max_valid_deposit.to_base58(),
            max_valid_deposit.to_emoji_string(),
            max_valid_deposit.to_hex(),
        ] {
            assert!(parse_destination_address(&encoded).is_ok());
            assert!(resolve_effective_payment_id(&encoded, None).is_ok());
        }

        for over_len in [longest_fitting + 1, 256] {
            let over = base_dual
                .clone()
                .with_memo_field_payment_id(vec![0x5a; over_len])
                .expect("oversized deposit address");
            for encoded in [over.to_base58(), over.to_emoji_string(), over.to_hex()] {
                assert!(parse_destination_address(&encoded).is_err());
                assert!(matches!(
                    resolve_effective_payment_id(&encoded, None),
                    Err(TransactionError::InvalidAddress(_))
                ));
            }
        }
    }

    fn funded_esmeralda_account(
        dir: &tempfile::TempDir,
        password: &str,
    ) -> (
        minotari_wallet::db::SqlitePool,
        minotari_wallet::db::AccountRow,
        tari_transaction_components::key_manager::KeyManager,
    ) {
        use chrono::Utc;
        use minotari_wallet::db::{
            create_account, get_account_by_name, init_db, insert_scanned_tip_block,
        };
        use r2d2_sqlite::rusqlite::named_params;
        use tari_common_types::seeds::cipher_seed::CipherSeed;
        use tari_script::script;
        use tari_transaction_components::{
            key_manager::wallet_types::{SeedWordsWallet, WalletType},
            test_helpers::{TestParams, create_wallet_output_with_data},
            transaction_components::OutputFeatures,
        };

        let pool = init_db(dir.path().join("wallet.db")).expect("db");
        let conn = pool.get().expect("connection");
        let wallet = WalletType::SeedWords(
            SeedWordsWallet::construct_new(CipherSeed::random()).expect("wallet"),
        );
        create_account(&conn, "test", &wallet, password).expect("create account");
        let account = get_account_by_name(&conn, "test")
            .expect("get account")
            .expect("account exists");
        insert_scanned_tip_block(&conn, account.id, 200, &[0u8; 32]).expect("insert tip");

        let key_manager = account.get_key_manager(password).expect("key manager");
        let output = create_wallet_output_with_data(
            script!(Nop).expect("script"),
            OutputFeatures::default(),
            &TestParams::new(&key_manager),
            MicroMinotari::from(5_000_000u64),
            &key_manager,
        )
        .expect("create output");
        conn.execute(
            "INSERT INTO outputs (
                account_id, tx_id, output_hash, mined_in_block_height, mined_in_block_hash,
                value, mined_timestamp, wallet_output_json, status, confirmed_height,
                confirmed_hash, is_burn, maturity
             ) VALUES (
                :account_id, 1, :hash, 100, :hash, :value, :ts, :json, 'UNSPENT', 100, :hash, 0, 0
             )",
            named_params! {
                ":account_id": account.id,
                ":hash": output.output_hash().to_vec(),
                ":value": 5_000_000i64,
                ":ts": Utc::now(),
                ":json": serde_json::to_string(&output).expect("serialize output"),
            },
        )
        .expect("insert output");
        (pool, account, key_manager)
    }

    #[test]
    fn pre_lock_validation_keeps_utxos_unlocked_and_signs_valid_deposits() {
        use super::{CONFIRMATION_WINDOW, SEND_FEE_PER_GRAM};
        use minotari_wallet::{
            db::fetch_unspent_outputs, transactions::manager::TransactionSender,
        };
        use tari_common::configuration::Network;
        use tari_common_types::{
            tari_address::TariAddressFeatures,
            types::{CompressedPublicKey, PrivateKey},
        };
        use tari_transaction_components::{
            consensus::ConsensusConstantsBuilder,
            offline_signing::{
                ConfirmationMode, PayloadSummary, present_payload_summary, sign_locked_transaction,
            },
        };
        use zeroize::Zeroizing;

        let dir = tempfile::tempdir().expect("temp dir");
        let password = "pass";
        let (pool, account, key_manager) = funded_esmeralda_account(&dir, password);
        let conn = pool.get().expect("connection");

        let single_one_sided = TariAddress::new_single_address(
            CompressedPublicKey::from_secret_key(&PrivateKey::from(31u64)),
            Network::Esmeralda,
            TariAddressFeatures::create_one_sided_only(),
        )
        .expect("single address");
        assert!(parse_destination_address(&single_one_sided.to_base58()).is_err());
        assert_eq!(
            fetch_unspent_outputs(&conn, account.id, 197, 200)
                .expect("unspent outputs")
                .len(),
            1,
            "refusing an invalid destination before start_new_transaction must keep UTXOs unlocked"
        );

        let valid_deposit = parse_destination_address(
            &TariAddress::new_dual_address(
                CompressedPublicKey::from_secret_key(&PrivateKey::from(37u64)),
                CompressedPublicKey::from_secret_key(&PrivateKey::from(41u64)),
                Network::Esmeralda,
                TariAddressFeatures::create_one_sided_only(),
                Some(vec![0xab; 32]),
            )
            .expect("deposit address")
            .to_base58(),
        )
        .expect("valid deposit parses");

        let mut sender = TransactionSender::new(
            pool,
            "test".to_string(),
            Zeroizing::new(password.to_string()),
            Network::Esmeralda,
            CONFIRMATION_WINDOW,
        )
        .expect("sender");
        sender.fee_per_gram = MicroMinotari::from(SEND_FEE_PER_GRAM);
        let prepared = sender
            .start_new_transaction(
                "valid-deposit".to_string(),
                Recipient {
                    address: valid_deposit,
                    amount: MicroMinotari::from(1_000_000u64),
                    payment_id: None,
                },
                300,
            )
            .expect("prepare");
        let summary = PayloadSummary::from_one_sided(prepared);
        let confirmation = present_payload_summary(
            &summary,
            ConfirmationMode::NonInteractive,
            &mut std::io::sink(),
            &mut std::io::empty(),
        )
        .expect("summary");
        assert!(
            sign_locked_transaction(
                &key_manager,
                ConsensusConstantsBuilder::new(Network::Esmeralda).build(),
                Network::Esmeralda,
                summary.confirm(confirmation).expect("confirm"),
            )
            .is_ok()
        );
    }
}
