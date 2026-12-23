// Copyright 2026. The Tari Project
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

//! The Ootle (L2) wallet, run in-process from the tari-ootle wallet SDK.
//!
//! Available on MainNet and Esmeralda. The L2 seed is the L1 seed, so a fresh store stays
//! "not enabled" until the user enables L2 behind the PIN, which restores the SDK seed
//! from the L1 seed words
//! and starts the services. The store's seed is encrypted with the per-install keyring
//! secret and the PIN, so the wallet phase only notes whether one exists: an enabled store
//! stays locked, and nothing L2 runs, until the user unlocks it with the PIN.

use std::{
    collections::HashMap,
    future::Future,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{
        Arc, LazyLock, Mutex as StdMutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use log::{error, info, warn};
use rusqlite::{Connection, OpenFlags};
use tari_common::configuration::Network;
use tari_common_types::seeds::mnemonic::{Mnemonic, MnemonicLanguage};
use tari_crypto::tari_utilities::{ByteArray, SafePassword};
use tari_engine_types::resource::Resource;
use tari_ootle_common_types::optional::Optional;
use tari_ootle_wallet_sdk::{
    CipherSeed, IndexerTrust, Network as OotleNetwork, OotleAddress, SeedWords, WalletSdk,
    WalletSdkConfig, WalletSdkSpec,
    apis::config::{ConfigApi, ConfigKey},
    cipher_seed::CipherSeedRestore,
    crypto::memo::Memo,
    local_key_store::LocalKeyStore,
    models::{AccountWithAddress, BalanceChangeSource, EpochBirthday, WalletEvent},
};
use tari_ootle_wallet_sdk_services::{
    Shutdown, ShutdownSignal,
    account_monitor::{AccountMonitor, AccountMonitorHandle},
    account_recovery::AccountRecoveryService,
    indexer_rest_api::IndexerRestApiNetworkInterface,
    notify::Notify,
    transaction_service::{TransactionService, TransactionServiceHandle},
    utxo_scanner::{StealthUtxoScannerWorker, UtxoRecovery, UtxoScannerHandle},
};
use tari_ootle_wallet_storage_sqlite::SqliteWalletStore;
use tari_shutdown::ShutdownSignal as PhaseSignal;
use tari_template_lib::{
    prelude::LOCKED,
    types::{
        ComponentAddress, Metadata, ResourceType, SubstateOwnerRule,
        access_rules::ResourceAccessRules,
        constants::{
            PUBLIC_IDENTITY_RESOURCE_ADDRESS, STEALTH_TARI_RESOURCE_ADDRESS, TOKEN_SYMBOL,
        },
        rule,
    },
};
use tauri::AppHandle;
use tokio::sync::{Mutex, MutexGuard, broadcast};
use tokio_util::task::TaskTracker;
use url::Url;
use zeroize::Zeroizing;

use crate::{
    configs::{
        config_core::{ConfigCore, check_ootle_indexers_network_lenient},
        trait_config::ConfigImpl,
    },
    credential_manager::CredentialManager,
    events::PinPromptContext,
    events_emitter::EventsEmitter,
    internal_wallet::InternalWallet,
    pin::PinManager,
    setup::setup_manager::{SetupManager, SetupPhase},
    tasks_tracker::TasksTrackers,
    wallet::{
        minotari_wallet::MinotariWalletManager,
        send_gate::{TransactionError, check_l2_allowed, network_supports_l2},
    },
};

mod claim;
mod network_stats;
mod send;
mod state;

pub use claim::{BurnProof, L2Burn, L2ClaimResult};
pub use network_stats::L2NetworkStats;
pub use send::{Conversion, L2TransferVisibility};
pub use state::L2WalletState;
use state::SeedSource;

const LOG_TARGET: &str = "tari::universe::ootle";
/// Same as tari_walletd: stop looking for more recovered accounts after this many misses.
const RECOVERY_ABANDON_COUNT: usize = 10;
/// How often the account monitor and stealth UTXO scanner poll the indexer for incoming funds.
const ACCOUNT_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
/// How long an L2 seed swap waits for the restarted wallet phase to find the new store.
const SWAP_OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(120);
/// Holds the id of the L1 wallet the store in the same directory belongs to, or
/// [`IMPORTED_SEED`].
const L1_WALLET_ID_FILE: &str = "l1-wallet-id";
/// Owner of a store restored from seed words the user imported for L2 only. Such a store
/// belongs to no L1 wallet, so an L1 wallet change leaves it alone.
const IMPORTED_SEED: &str = "imported";

pub struct OotleWalletSpec;

impl WalletSdkSpec for OotleWalletSpec {
    type KeyStore = LocalKeyStore;
    type NetworkInterface = IndexerRestApiNetworkInterface;
    type Store = SqliteWalletStore;
}

type OotleSdk = WalletSdk<OotleWalletSpec>;

static INSTANCE: LazyLock<OotleWalletManager> = LazyLock::new(|| OotleWalletManager {
    sdk: Mutex::new(None),
    notify: Notify::new(100),
    transactions: Mutex::new(None),
    monitor: Mutex::new(None),
    utxo_scanner: Mutex::new(None),
    store_dir: Mutex::new(None),
    seed_imported: AtomicBool::new(false),
    locked: AtomicBool::new(false),
    found: tokio::sync::Notify::new(),
    lifecycle: Mutex::new(None),
    auto_claims: StdMutex::new(HashMap::new()),
});

pub struct OotleWalletManager {
    sdk: Mutex<Option<OotleSdk>>,
    notify: Notify<WalletEvent>,
    /// Set once the services run, which is when L2 is enabled.
    transactions: Mutex<Option<TransactionServiceHandle>>,
    monitor: Mutex<Option<AccountMonitorHandle>>,
    utxo_scanner: Mutex<Option<UtxoScannerHandle>>,
    /// Where the open store lives, set on every open.
    store_dir: Mutex<Option<PathBuf>>,
    /// Whether the open store holds imported seed words rather than the L1 seed.
    seed_imported: AtomicBool,
    /// The store holds a seed but is not open: it needs the PIN.
    locked: AtomicBool,
    /// Wakes whoever waits for the wallet phase to have looked for the store.
    found: tokio::sync::Notify,
    /// Held for the whole of finding, opening, replacing and rebuilding the store, so a
    /// wallet phase restart, an unlock, a swap and a forgotten PIN reset never interleave.
    /// Holds the tracker and signal of the wallet phase that last found the store: the
    /// services run on them, and an unlock after that phase stopped (a restart whose new
    /// phase has not found the store yet) is refused.
    lifecycle: Mutex<Option<(TaskTracker, PhaseSignal)>>,
    /// Per-commitment auto-claim state for the current unlock session.
    auto_claims: StdMutex<HashMap<String, claim::AutoClaimAttempt>>,
}

impl OotleWalletManager {
    /// Excludes opens and seed swaps until reset has removed the store and restarted.
    pub(crate) async fn lock_lifecycle() -> MutexGuard<'static, Option<(TaskTracker, PhaseSignal)>>
    {
        INSTANCE.lifecycle.lock().await
    }

    /// Releases the SQLite store after the wallet phase's services have stopped. The
    /// caller keeps the lifecycle lock through deletion so the store cannot reopen.
    pub(crate) async fn close_database(
        _lifecycle: &MutexGuard<'_, Option<(TaskTracker, PhaseSignal)>>,
    ) {
        INSTANCE.sdk.lock().await.take();
        INSTANCE.transactions.lock().await.take();
        INSTANCE.monitor.lock().await.take();
        INSTANCE.utxo_scanner.lock().await.take();
    }

    /// Finds the L2 store and notes whether L2 was enabled in it, which leaves it locked
    /// until [`Self::enable`] opens it with the PIN. Does nothing on unsupported networks.
    pub async fn initialize(data_dir: &Path) -> Result<(), anyhow::Error> {
        let mut lifecycle = INSTANCE.lifecycle.lock().await;
        let result = Self::find_store(data_dir).await;
        if result.is_ok() {
            let phase = &TasksTrackers::current().wallet_phase;
            *lifecycle = Some((phase.get_task_tracker().await, phase.get_signal().await));
        }
        drop(lifecycle);
        INSTANCE.found.notify_waiters();
        result
    }

    async fn find_store(data_dir: &Path) -> Result<(), anyhow::Error> {
        let network = Network::get_current_or_user_setting_or_default();
        if !network_supports_l2(network) {
            info!(target: LOG_TARGET, "L2 wallet skipped, not available on {network}");
            return Ok(());
        }
        let store_dir = l2_store_dir(data_dir, network);
        // A restart of the wallet phase leaves the old store open; let it go before the
        // directory might be deleted below.
        INSTANCE.sdk.lock().await.take();
        INSTANCE.transactions.lock().await.take();
        INSTANCE.monitor.lock().await.take();
        INSTANCE.utxo_scanner.lock().await.take();
        recover_store_swap(&store_dir)?;
        let reset = match InternalWallet::tari_wallet_details().await {
            Some(details) => claim_store_for(&store_dir, details.id.as_str())?,
            None => false,
        };
        let owner = std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).ok();
        INSTANCE
            .seed_imported
            .store(owner.as_deref() == Some(IMPORTED_SEED), Ordering::Relaxed);
        let locked = stored_seed(&store_dir)?.is_some();
        INSTANCE.locked.store(locked, Ordering::Relaxed);
        *INSTANCE.store_dir.lock().await = Some(store_dir);

        if reset {
            info!(target: LOG_TARGET, "L2 store belonged to a replaced L1 wallet, removed it");
        } else if locked {
            info!(target: LOG_TARGET, "L2 wallet on {network} is locked until the PIN is entered");
        } else {
            info!(target: LOG_TARGET, "L2 wallet on {network} is not enabled yet");
        }
        EventsEmitter::emit_l2_wallet_state(closed_state()).await;
        Ok(())
    }

    /// Asks for the PIN, opens the store with it and starts the services. A store L2 was
    /// never enabled in gets the L1 seed restored into it first; that is how L2 is turned
    /// on. A locked store is unlocked; one older builds encrypted with the keyring secret
    /// alone is rebuilt under the secret and the PIN from its own seed words. Refused
    /// without a PIN or on unsupported networks.
    pub async fn enable(app_handle: &AppHandle) -> Result<(), TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        let pin = PinManager::get_validated_pin(app_handle, Some(PinPromptContext::L2Unlock))
            .await
            .map_err(wallet_error)?;
        open_and_start(&pin).await
    }

    /// Has the user create a PIN and opens L2 with it, so turning L2 on from a wallet with
    /// no PIN asks for the PIN once. Refused on unsupported networks.
    pub async fn create_pin_and_enable(app_handle: &AppHandle) -> Result<(), TransactionError> {
        check_l2_allowed(Network::get_current_or_user_setting_or_default(), true).await?;
        let pin = InternalWallet::create_pin(app_handle)
            .await
            .map_err(wallet_error)?;
        EventsEmitter::emit_pin_locked(true).await;
        open_and_start(&pin).await
    }

    /// Moves the L2 store onto the new PIN after the user reset a forgotten one. Its seed
    /// is encrypted with the old PIN, so it is rebuilt: from the L1 seed when it holds the
    /// L1 seed, from its own words when an older build encrypted it with the keyring
    /// secret alone and that still opens it. A store of imported words
    /// under the forgotten PIN can't be opened by anyone any more and is deleted, so the
    /// user can enable L2 again. Works from the store on disk under `data_dir`, so it also
    /// covers a reset before the wallet phase has found the store.
    pub async fn reset_forgotten_pin(
        data_dir: &Path,
        l1_seed: &tari_common_types::seeds::cipher_seed::CipherSeed,
        pin: &tari_utilities::SafePassword,
    ) -> Result<(), TransactionError> {
        let lifecycle = INSTANCE.lifecycle.lock().await;
        let store_dir = l2_store_dir(data_dir, Network::get_current_or_user_setting_or_default());
        let Some(seed) = stored_seed(&store_dir).map_err(wallet_error)? else {
            return Ok(());
        };
        let pin = pin_text(pin)?;
        let secret = keyring_secret()?;
        let password = store_password(&secret, pin);
        // The new PIN can be the old one, which leaves nothing to do.
        if decipher_words(&seed, &password)
            .map_err(wallet_error)?
            .is_some()
        {
            return Ok(());
        }
        let owner =
            std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).map_err(wallet_error)?;
        // An older build encrypted the store with the keyring secret alone.
        let words = match decipher_words(&seed, &secret).map_err(wallet_error)? {
            Some(words) => Some(words),
            None if owner != IMPORTED_SEED => Some(l2_seed_words(l1_seed).map_err(wallet_error)?),
            None => None,
        };
        replace_store(&lifecycle, &store_dir, words.as_ref(), &owner, &password).await
    }

    /// The L2 seed words, once the user enters their PIN. Refused without a PIN, on
    /// unsupported networks, and before L2 is enabled.
    pub async fn seed_words(app_handle: &AppHandle) -> Result<Vec<String>, TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        let mut sdk = started_sdk().await?;
        PinManager::get_validated_pin_if_defined(app_handle, Some(PinPromptContext::L2SeedExport))
            .await
            .map_err(wallet_error)?;
        let words = sdk
            .load_seed_words()
            .map_err(wallet_error)?
            .ok_or_else(|| TransactionError::Disabled("Layer 2 is not enabled".to_string()))?;
        (0..words.len())
            .map(|i| words.get_word(i).cloned().map_err(wallet_error))
            .collect()
    }

    /// Replaces the L2 wallet with one restored from `seed_words`, which belong to L2
    /// only, once the user enters their PIN. The words are checked before anything is
    /// touched. Refused without a PIN or on unsupported networks.
    pub async fn import_seed_words(
        app_handle: &AppHandle,
        seed_words: Vec<String>,
    ) -> Result<(), TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        let words = parse_seed_words(&seed_words)?;
        let pin = PinManager::get_validated_pin(app_handle, Some(PinPromptContext::L2SeedImport))
            .await
            .map_err(wallet_error)?;
        let password = store_password(&keyring_secret()?, pin_text(&pin)?);
        let found = INSTANCE.found.notified();
        // The restarted phase's initialize takes the lock, so let it go before waiting.
        let lifecycle = INSTANCE.lifecycle.lock().await;
        let store_dir = found_store_dir().await?;
        replace_store(
            &lifecycle,
            &store_dir,
            Some(&words),
            IMPORTED_SEED,
            &password,
        )
        .await?;
        drop(lifecycle);
        open_after_swap(found, &pin).await;
        Ok(())
    }

    /// Replaces the L2 wallet with one restored from the L1 seed, undoing an import, once
    /// the user enters their PIN. Refused without a PIN or on unsupported networks.
    pub async fn use_l1_seed(app_handle: &AppHandle) -> Result<(), TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        let wallet_id = InternalWallet::tari_wallet_details()
            .await
            .ok_or_else(|| TransactionError::WalletError("No L1 wallet found".to_string()))?
            .id;
        let pin = PinManager::get_validated_pin(app_handle, Some(PinPromptContext::L2SeedReset))
            .await
            .map_err(wallet_error)?;
        let seed = InternalWallet::get_tari_seed(Some(pin.clone()))
            .await
            .map_err(wallet_error)?;
        let words = l2_seed_words(&seed).map_err(wallet_error)?;
        let password = store_password(&keyring_secret()?, pin_text(&pin)?);
        let found = INSTANCE.found.notified();
        let lifecycle = INSTANCE.lifecycle.lock().await;
        let store_dir = found_store_dir().await?;
        replace_store(
            &lifecycle,
            &store_dir,
            Some(&words),
            wallet_id.as_str(),
            &password,
        )
        .await?;
        drop(lifecycle);
        open_after_swap(found, &pin).await;
        Ok(())
    }

    /// Everything the L2 panel shows. Refused without a PIN or on unsupported networks, and
    /// before the wallet phase has found the store. A store that was never enabled reports
    /// `enabled: false`, a locked one `enabled: true, locked: true`, both with no accounts.
    pub async fn state() -> Result<L2WalletState, TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        if let Some(sdk) = INSTANCE.sdk.lock().await.clone() {
            return state::build_state(&sdk).map_err(wallet_error);
        }
        if INSTANCE.store_dir.lock().await.is_none() {
            return Err(not_started());
        }
        Ok(closed_state())
    }

    /// Immediately scans the indexer for every L2 account's vault balances and stealth UTXOs,
    /// then emits and returns the refreshed [`L2WalletState`].
    pub async fn refresh_balance() -> Result<L2WalletState, TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        let sdk = started_sdk().await?;
        let monitor = account_monitor().await?;
        let scanner = utxo_scanner().await?;
        let refreshed = refresh_accounts(&sdk, &monitor, &scanner).await;
        // Emit even when one account failed, so the ones that refreshed still show.
        let next = state::build_state(&sdk).map_err(wallet_error)?;
        EventsEmitter::emit_l2_wallet_state(next.clone()).await;
        refreshed.map(|()| next)
    }

    /// The public key the default account gets (account key index 0), derived locally so a
    /// burn can name it before recovery has written any account. Read-only, no network call.
    pub async fn default_claim_public_key() -> Result<String, TransactionError> {
        default_claim_public_key(&started_sdk().await?)
    }

    /// Parses an Ootle address for the current network. Called before a send touches
    /// the gate, so a typo never reaches the PIN prompt.
    pub fn parse_address(address: &str) -> Result<OotleAddress, TransactionError> {
        parse_address(
            address,
            ootle_network(Network::get_current_or_user_setting_or_default()),
        )
    }

    /// Sends `amount` micro XTR from `account` (a component address) to `destination`,
    /// with `visibility` and `memo` on the output, once the user enters their PIN, and
    /// returns the L2 transaction id. The caller has already passed the send gate.
    pub async fn send_xtr(
        app_handle: &AppHandle,
        account: &str,
        destination: OotleAddress,
        amount: u64,
        visibility: L2TransferVisibility,
        memo: Option<Memo>,
        pin_context: PinPromptContext,
    ) -> Result<String, TransactionError> {
        let sdk = started_sdk().await?;
        let transactions = transaction_service().await?;
        let account = wallet_account(&sdk, account)?;

        let output = send::transfer_output(destination, amount, visibility, memo);
        let approve_fee = async |fee| approve_l2_fee(app_handle, pin_context, fee).await;
        let id = send::send_xtr(&sdk, &transactions, account, output, approve_fee)
            .await
            .map_err(|e| TransactionError::WalletError(format!("L2 send failed: {e}")))?;
        info!(target: LOG_TARGET, "L2 send submitted: {id}");
        emit_state(&sdk).await;
        Ok(id.to_string())
    }

    /// The Ootle address of the wallet's own account `account` (a component address), for
    /// the PIN prompt of a conversion. Fails for an account this wallet doesn't hold.
    pub async fn account_address(account: &str) -> Result<String, TransactionError> {
        let sdk = started_sdk().await?;
        Ok(wallet_account(&sdk, account)?.address().to_string())
    }

    /// Shields or unshields `amount` micro XTR of `account`'s own funds once the user enters
    /// their PIN, and returns the L2 transaction id. The caller has already passed the send
    /// gate.
    pub async fn convert_xtr(
        app_handle: &AppHandle,
        account: &str,
        conversion: Conversion,
        amount: u64,
        pin_context: PinPromptContext,
    ) -> Result<String, TransactionError> {
        let sdk = started_sdk().await?;
        let transactions = transaction_service().await?;
        let account = wallet_account(&sdk, account)?;

        let approve_fee = async |fee| approve_l2_fee(app_handle, pin_context, fee).await;
        let id = send::convert_xtr(
            &sdk,
            &transactions,
            account,
            conversion,
            amount,
            approve_fee,
        )
        .await
        .map_err(|e| {
            TransactionError::WalletError(format!("L2 {} failed: {e}", conversion.as_str()))
        })?;
        info!(target: LOG_TARGET, "L2 {} submitted: {id}", conversion.as_str());
        emit_state(&sdk).await;
        Ok(id.to_string())
    }

    /// The most of `account`'s funds a `conversion` can move once it pays its own fee, in
    /// micro XTR. The caller holds the send gate permit, so no spend builds alongside the
    /// dry run.
    pub async fn max_conversion(
        account: &str,
        conversion: Conversion,
    ) -> Result<u64, TransactionError> {
        let sdk = started_sdk().await?;
        let transactions = transaction_service().await?;
        let account = wallet_account(&sdk, account)?;
        send::max_conversion(&sdk, &transactions, account, conversion)
            .await
            .map_err(|e| {
                TransactionError::WalletError(format!(
                    "Couldn't work out the most you can {}: {e}",
                    conversion.as_str()
                ))
            })
    }

    /// Points the open wallet at `indexers`. The active indexer stays active if it is
    /// among them, otherwise the SDK picks one at random. Every indexer call builds its
    /// client from the SDK's shared endpoint, and the finalization stream resubscribes
    /// there when its connection drops, so nothing restarts and the store stays unlocked.
    /// A closed store picks the URLs up from the config when it opens.
    pub async fn set_indexer_urls(indexers: Vec<Url>) {
        if let Some(sdk) = INSTANCE.sdk.lock().await.as_ref() {
            let network = sdk.get_network_interface();
            match network.set_endpoints(indexers) {
                Ok(()) => {
                    info!(target: LOG_TARGET, "L2 wallet now uses indexer {}", network.get_endpoint())
                }
                Err(e) => {
                    warn!(target: LOG_TARGET, "Could not switch the L2 wallet's indexers: {e}")
                }
            }
        }
    }

    /// Burns to L2 made from this wallet and whether they can be claimed yet. Refused
    /// without a PIN or on unsupported networks.
    pub async fn burns() -> Result<Vec<L2Burn>, TransactionError> {
        check_l2_allowed(
            Network::get_current_or_user_setting_or_default(),
            PinManager::pin_locked().await,
        )
        .await?;
        let mut burns = listed_burns().await?;
        claim::mark_foreign(&started_sdk().await?, &mut burns).map_err(wallet_error)?;
        Ok(burns)
    }

    /// The claimable proof for the burn with this commitment, and its file name.
    pub fn find_claimable_burn(commitment: &str) -> Result<(String, BurnProof), TransactionError> {
        claim::find_claimable(&burn_proofs_dir()?, commitment).map_err(wallet_error)
    }

    pub fn save_burn_proof(
        proof_file: &str,
        destination: &std::path::Path,
    ) -> Result<(), TransactionError> {
        claim::save_proof_copy(&burn_proofs_dir()?, proof_file, destination).map_err(wallet_error)
    }

    /// Claims a burn into the wallet account its claim key belongs to once the user
    /// enters their PIN, and returns the L2 transaction id. The caller has already
    /// passed the send gate.
    pub async fn claim_burn(
        app_handle: &AppHandle,
        file_name: String,
        proof: BurnProof,
        pin_context: PinPromptContext,
    ) -> Result<String, TransactionError> {
        let sdk = started_sdk().await?;
        let transactions = transaction_service().await?;
        let approve_fee = async |fee| approve_l2_fee(app_handle, pin_context, fee).await;
        let id = claim::claim_burn(&sdk, &transactions, proof, file_name, approve_fee)
            .await
            .map_err(|e| {
                // The error can name claim keys and the burn amount, so only the UI gets it.
                warn!(target: LOG_TARGET, "L2 claim failed");
                TransactionError::WalletError(format!("L2 claim failed: {e}"))
            })?;
        info!(target: LOG_TARGET, "L2 claim submitted: {id}");
        emit_state(&sdk).await;
        Ok(id.to_string())
    }
}

/// Opens the store with the keyring secret and the PIN and starts the services, restoring
/// the L1 seed into a store L2 was never enabled in first. A store older builds encrypted
/// with the keyring secret alone is moved onto the secret and the PIN. Does nothing when
/// the store is already open, and is refused while the wallet phase that found the store
/// is stopped.
async fn open_and_start(pin: &tari_utilities::SafePassword) -> Result<(), TransactionError> {
    let lifecycle = INSTANCE.lifecycle.lock().await;
    let Some((tracker, phase_signal)) = lifecycle.clone().filter(|(_, s)| !s.is_triggered()) else {
        return Err(not_started());
    };
    let mut guard = INSTANCE.sdk.lock().await;
    if guard.is_some() {
        return Ok(());
    }
    let store_dir = found_store_dir().await?;
    let (network, indexer_urls) = network_and_indexer().await?;
    check_ootle_indexers_network_lenient(&indexer_urls, network)
        .await
        .map_err(wallet_error)?;
    let secret = keyring_secret()?;
    let pin_str = pin_text(pin)?;
    let sdk = match stored_seed(&store_dir).map_err(wallet_error)? {
        Some(seed) => {
            // A store holding the L1 seed is rebuilt from it when no password opens it any
            // more (a lost keyring entry); the L1 seed is the L2 seed, so nothing is lost.
            let l1_words = match seed_source() {
                SeedSource::L1 => {
                    let l1_seed = InternalWallet::get_tari_seed(Some(pin.clone()))
                        .await
                        .map_err(wallet_error)?;
                    Some(l2_seed_words(&l1_seed).map_err(wallet_error)?)
                }
                SeedSource::Imported => None,
            };
            open_enabled_store(
                &store_dir,
                network,
                indexer_urls,
                &seed,
                &secret,
                pin_str,
                l1_words.as_ref(),
            )
            .map_err(wallet_error)?
        }
        None => {
            let seed = InternalWallet::get_tari_seed(Some(pin.clone()))
                .await
                .map_err(wallet_error)?;
            let seed_words = l2_seed_words(&seed).map_err(wallet_error)?;
            let password = store_password(&secret, pin_str);
            // A seedless store with ootle v0.44's schema holds nothing; build it afresh.
            if has_old_schema(&store_dir).map_err(wallet_error)? {
                let owner = std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE))
                    .map_err(wallet_error)?;
                restore_store(
                    &store_dir,
                    network,
                    indexer_urls.clone(),
                    &password,
                    &seed_words,
                    &owner,
                )
                .map_err(wallet_error)?;
                open_sdk(&store_dir, network, indexer_urls, &password).map_err(wallet_error)?
            } else {
                let mut sdk =
                    open_sdk(&store_dir, network, indexer_urls, &password).map_err(wallet_error)?;
                sdk.initialize_cipher_seed(CipherSeedRestore::FromSeedWords(&seed_words))
                    .map_err(wallet_error)?;
                sdk
            }
        }
    };
    let needs_recovery = sdk.is_recovery_needed().map_err(wallet_error)?;
    start_services(&sdk, needs_recovery, tracker, phase_signal)
        .await
        .map_err(wallet_error)?;
    INSTANCE.locked.store(false, Ordering::Relaxed);
    *guard = Some(sdk);
    info!(target: LOG_TARGET, "L2 wallet unlocked");
    Ok(())
}

/// Opens the store a swap just built with the PIN the user entered for the swap, once the
/// restarted wallet phase has found it (`found` must be taken before the swap), so they
/// aren't asked again. When that takes too long, or opening fails, the store stays locked
/// and the Unlock button takes it from there.
async fn open_after_swap(
    found: tokio::sync::futures::Notified<'_>,
    pin: &tari_utilities::SafePassword,
) {
    if tokio::time::timeout(SWAP_OPEN_WAIT, found).await.is_err() {
        warn!(target: LOG_TARGET, "Wallet phase did not reach the L2 store in time, it stays locked");
        return;
    }
    if let Err(e) = open_and_start(pin).await {
        warn!(target: LOG_TARGET, "Could not open the new L2 store, it stays locked: {e}");
    }
}

/// Stops the wallet phase (which runs the L2 services), swaps the store in `store_dir` for
/// one restored from `words`, encrypted with `password` and owned by `owner` (or just
/// deletes it when there are no words), then resumes the phase, which finds the store
/// locked and sends the new state. Unlocking starts the services with recovery on. The
/// phase resumes even when the swap fails, so the L1 wallet always comes back. The caller
/// holds the lifecycle lock and lets it go before waiting for the resumed phase, whose
/// initialize takes it.
async fn replace_store(
    _lifecycle: &MutexGuard<'_, Option<(TaskTracker, PhaseSignal)>>,
    store_dir: &Path,
    words: Option<&SeedWords>,
    owner: &str,
    password: &str,
) -> Result<(), TransactionError> {
    let (network, indexer_urls) = network_and_indexer().await?;
    check_ootle_indexers_network_lenient(&indexer_urls, network)
        .await
        .map_err(wallet_error)?;

    // The lock restart_phases holds, so a node-type or Tor restart cannot stop and resume
    // the wallet phase in the middle of the swap and leave two wallet phases running.
    // Taken under the lifecycle lock: safe, because restart_phases never waits for the
    // lifecycle lock while holding this one (the resumed phase's initialize, which takes
    // it, runs on a spawned task).
    let _restart = SetupManager::get_instance().restart_safe_lock().await;
    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet])
        .await;
    OotleWalletManager::close_database(_lifecycle).await;
    let result = match words {
        Some(words) => restore_store(store_dir, network, indexer_urls, password, words, owner),
        None => std::fs::remove_dir_all(store_dir).map_err(Into::into),
    };
    SetupManager::get_instance()
        .resume_phases(vec![SetupPhase::Wallet])
        .await;
    result.map_err(wallet_error)?;
    match words {
        Some(_) => info!(target: LOG_TARGET, "L2 wallet restored from seed words, owner {owner}"),
        None => info!(target: LOG_TARGET, "L2 store no one can open any more, removed it"),
    }
    Ok(())
}

/// `<data dir>/ootle-wallet/<network>`.
fn l2_store_dir(data_dir: &Path, network: Network) -> PathBuf {
    data_dir.join("ootle-wallet").join(network.as_key_str())
}

/// Where the store lives, once the wallet phase has found it.
async fn found_store_dir() -> Result<PathBuf, TransactionError> {
    INSTANCE
        .store_dir
        .lock()
        .await
        .clone()
        .ok_or_else(not_started)
}

/// The network and its indexers. Local store recovery must also work offline.
async fn network_and_indexer() -> Result<(Network, Vec<Url>), TransactionError> {
    let indexer_urls = ConfigCore::content().await.ootle_indexer_urls();
    if indexer_urls.is_empty() {
        return Err(TransactionError::Disabled(
            "No Ootle indexer configured".to_string(),
        ));
    }
    Ok((
        Network::get_current_or_user_setting_or_default(),
        indexer_urls,
    ))
}

/// The seed as it sits enciphered in the store, or None when L2 was never enabled in it.
fn stored_seed(store_dir: &Path) -> Result<Option<Zeroizing<Box<[u8]>>>, anyhow::Error> {
    let db = store_dir.join("wallet.sqlite");
    if !db.exists() {
        return Ok(None);
    }
    // A v0.44 store lacks tables later migrations alter, so they fail on it. Its config
    // table already reads as-is, and the store is rebuilt from that seed anyway.
    let old_schema = has_old_schema(store_dir)?;
    let store = SqliteWalletStore::try_open(db)?;
    if !old_schema {
        store.run_migrations()?;
    }
    Ok(ConfigApi::new(&store)
        .get::<Zeroizing<Box<[u8]>>>(ConfigKey::CipherSeed)
        .optional()?)
}

/// Whether the store in `store_dir` was made by ootle v0.44 (Universe 1.6.16 and 1.6.17).
/// Later ootle squashed its migrations into the one v0.44 recorded first, so such a store
/// reads as migrated while it lacks tables the wallet now needs. Checked by one of those
/// tables, which every verified indexer read uses, rather than by the migration records,
/// whose names say nothing about the schema.
fn has_old_schema(store_dir: &Path) -> Result<bool, anyhow::Error> {
    let db = store_dir.join("wallet.sqlite");
    if !db.exists() {
        return Ok(false);
    }
    let conn = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tables: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'trusted_validator_sets'",
        [],
        |row| row.get(0),
    )?;
    Ok(tables == 0)
}

/// The seed words in an enciphered `seed`, or None when `password` does not open it.
fn decipher_words(seed: &[u8], password: &str) -> Result<Option<SeedWords>, anyhow::Error> {
    match CipherSeed::from_enciphered_bytes(seed, Some(SafePassword::from(password))) {
        Ok(seed) => Ok(Some(seed.to_mnemonic(MnemonicLanguage::English, None)?)),
        Err(_) => Ok(None),
    }
}

/// Opens the store in `store_dir`, whose enciphered seed is `seed`, with the password made
/// of the keyring `secret` and the `pin`. A store older builds encrypted with the secret
/// alone, or made with ootle v0.44's schema, is rebuilt under that password from its own
/// seed words first, keeping its owner. One neither opens is rebuilt from `l1_words` when
/// there are any (the store holds the L1 seed), and left as it is otherwise (imported
/// words no one can recover).
fn open_enabled_store(
    store_dir: &Path,
    network: Network,
    indexer_urls: Vec<Url>,
    seed: &[u8],
    secret: &str,
    pin: &str,
    l1_words: Option<&SeedWords>,
) -> Result<OotleSdk, anyhow::Error> {
    let password = store_password(secret, pin);
    let words = decipher_words(seed, &password)?;
    if words.is_none() || has_old_schema(store_dir)? {
        let words = match words {
            Some(words) => words,
            None => match decipher_words(seed, secret)? {
                Some(words) => words,
                None => l1_words.cloned().ok_or_else(|| {
                    anyhow::anyhow!("The Layer 2 wallet does not open with this PIN")
                })?,
            },
        };
        let owner = std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE))?;
        restore_store(
            store_dir,
            network,
            indexer_urls.clone(),
            &password,
            &words,
            &owner,
        )?;
        info!(target: LOG_TARGET, "L2 store rebuilt from its seed words onto the current schema, the keyring secret and the PIN");
    }
    open_sdk(store_dir, network, indexer_urls, &password)
}

/// What the panel gets while the store is not open: enabled and locked, or not enabled.
fn closed_state() -> L2WalletState {
    let locked = INSTANCE.locked.load(Ordering::Relaxed);
    L2WalletState {
        enabled: locked,
        locked,
        seed_source: seed_source(),
        ..Default::default()
    }
}

/// The PIN as text.
fn pin_text(pin: &tari_utilities::SafePassword) -> Result<&str, TransactionError> {
    std::str::from_utf8(pin.reveal()).map_err(wallet_error)
}

/// The per-install keyring secret the store password starts with, minted on first use.
fn keyring_secret() -> Result<Zeroizing<String>, TransactionError> {
    CredentialManager::ootle_keyring_password().map_err(wallet_error)
}

/// The password the store is encrypted with: the keyring secret followed by the PIN, so
/// neither a copy of the store file with the PIN nor the keyring alone opens it.
fn store_password(secret: &str, pin: &str) -> Zeroizing<String> {
    Zeroizing::new(format!("{secret}{pin}"))
}

fn not_started() -> TransactionError {
    TransactionError::Disabled("The L2 wallet has not started yet".to_string())
}

/// Replaces the store in `store_dir` with a new one restored from `words`, marked as
/// owned by `owner`. The old store is moved aside first and only deleted once the new
/// one is complete. If building the new one fails, the old one goes back in place. Does
/// not touch the network.
fn restore_store(
    store_dir: &Path,
    network: Network,
    indexer_urls: Vec<Url>,
    password: &str,
    words: &SeedWords,
    owner: &str,
) -> Result<(), anyhow::Error> {
    let old_dir = store_dir.with_extension("old");
    let had_old = store_dir.exists();
    if had_old {
        std::fs::rename(store_dir, &old_dir)?;
    }
    let result = create_store(store_dir, network, indexer_urls, password, words, owner);
    if result.is_err() {
        if let Err(e) = std::fs::remove_dir_all(store_dir) {
            warn!(target: LOG_TARGET, "Could not remove the unfinished L2 store: {e}");
        }
        if had_old {
            std::fs::rename(&old_dir, store_dir).map_err(|e| {
                anyhow::anyhow!(
                    "L2 restore failed and the old store could not be put back, it is in {}: {e}",
                    old_dir.display()
                )
            })?;
        }
        return result;
    }
    if had_old && let Err(e) = std::fs::remove_dir_all(&old_dir) {
        warn!(target: LOG_TARGET, "Could not remove the old L2 store: {e}");
    }
    Ok(())
}

/// Settles a [`restore_store`] swap cut short by a crash. The owner file is the last
/// thing a swap writes, so a store dir with it means the swap completed and only the
/// old store's cleanup was lost. Without it the new store is unfinished and the old one
/// goes back in place.
fn recover_store_swap(store_dir: &Path) -> Result<(), anyhow::Error> {
    let old_dir = store_dir.with_extension("old");
    if !old_dir.exists() {
        return Ok(());
    }
    if store_dir.join(L1_WALLET_ID_FILE).exists() {
        std::fs::remove_dir_all(&old_dir)?;
    } else {
        if store_dir.exists() {
            std::fs::remove_dir_all(store_dir)?;
        }
        std::fs::rename(&old_dir, store_dir)?;
        warn!(target: LOG_TARGET, "L2 store swap was cut short, put the old store back");
    }
    Ok(())
}

fn create_store(
    store_dir: &Path,
    network: Network,
    indexer_urls: Vec<Url>,
    password: &str,
    words: &SeedWords,
    owner: &str,
) -> Result<(), anyhow::Error> {
    let mut sdk = open_sdk(store_dir, network, indexer_urls, password)?;
    sdk.initialize_cipher_seed(CipherSeedRestore::FromSeedWords(words))?;
    std::fs::write(store_dir.join(L1_WALLET_ID_FILE), owner)?;
    Ok(())
}

/// Seed words typed by the user, checked to be a valid seed.
fn parse_seed_words(seed_words: &[String]) -> Result<SeedWords, TransactionError> {
    let mut words = SeedWords::new(vec![]);
    for word in seed_words {
        words.push(word.trim().to_string());
    }
    CipherSeed::from_mnemonic(&words, None)
        .map_err(|e| TransactionError::WalletError(format!("Invalid seed words: {e}")))?;
    Ok(words)
}

/// Whether the open store holds imported seed words or the L1 seed.
fn seed_source() -> SeedSource {
    if INSTANCE.seed_imported.load(Ordering::Relaxed) {
        SeedSource::Imported
    } else {
        SeedSource::L1
    }
}

/// Pending burns from the L1 wallet db and the proof files on disk, before the checks
/// against the L2 wallet.
async fn listed_burns() -> Result<Vec<L2Burn>, TransactionError> {
    let pending = MinotariWalletManager::pending_burns()
        .await
        .map_err(wallet_error)?
        .into_iter()
        .map(|(row, abandoned)| {
            let amount = u64::try_from(row.value).unwrap_or_default();
            let mut burn =
                L2Burn::pending(hex::encode(&row.commitment), row.claim_public_key, amount);
            if abandoned {
                burn.status = "abandoned";
            }
            burn
        })
        .collect();
    let times = MinotariWalletManager::burn_times()
        .await
        .map_err(wallet_error)?;
    claim::list_burns(&burn_proofs_dir()?, pending, &times).map_err(wallet_error)
}

/// A new burn or proof file is an L1 side change, so no wallet event reports it. Sends
/// the L2 state when the burn list changed since `last`, which makes the panel refetch
/// its burns, and automatically submits claims for burns the L2 can take.
async fn poll_burns(
    sdk: &OotleSdk,
    transactions: &TransactionServiceHandle,
    last: &mut Option<Vec<L2Burn>>,
    stats: Option<&L2NetworkStats>,
) {
    let mut burns = match listed_burns().await {
        Ok(burns) => burns,
        Err(e) => {
            warn!(target: LOG_TARGET, "Could not list burns to L2: {e}");
            return;
        }
    };
    if last.as_ref() != Some(&burns) {
        *last = Some(burns.clone());
        emit_state(sdk).await;
    }
    let Some(stats) = stats else {
        return;
    };
    if let Err(e) = claim::mark_foreign(sdk, &mut burns) {
        warn!(target: LOG_TARGET, "Could not check burn claim keys: {e}");
        return;
    }
    auto_claim_burns(sdk, transactions, &burns, stats.epoch, stats.block_height).await;
}

/// Automatically claims burns that belong to one of this wallet's L2 accounts once the L2
/// is past their epoch, skipping the PIN prompt: the fee comes out of the user's own burn.
/// A claim that errors is retried on the next block, a few times unless the L2 just can't
/// take it yet; a burn that keeps failing stays for the manual Claim button.
async fn auto_claim_burns(
    sdk: &OotleSdk,
    transactions: &TransactionServiceHandle,
    burns: &[L2Burn],
    epoch: u64,
    block_height: u64,
) {
    let proof_dir = match burn_proofs_dir() {
        Ok(dir) => dir,
        Err(e) => {
            warn!(target: LOG_TARGET, "Could not resolve burn proofs dir: {e}");
            return;
        }
    };
    let ready = {
        let attempts = INSTANCE
            .auto_claims
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        claim::ready_for_auto_claim(sdk, &proof_dir, burns, epoch, block_height, &attempts)
    };
    let ready = match ready {
        Ok(ready) => ready,
        Err(e) => {
            warn!(target: LOG_TARGET, "Could not check burns for auto-claim: {e}");
            return;
        }
    };
    for (commitment, file_name, proof) in ready {
        let Ok(permit) = crate::wallet::send_gate::try_exclusive_permit() else {
            break;
        };
        let result = claim::claim_burn(sdk, transactions, proof, file_name, async |_| Ok(())).await;
        drop(permit);
        let state = {
            let mut attempts = INSTANCE
                .auto_claims
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let state = match &result {
                Ok(id) => {
                    info!(target: LOG_TARGET, "L2 auto-claim submitted: {id}");
                    claim::AutoClaimAttempt::RetryAfterBlock {
                        height: block_height,
                        errors: 0,
                    }
                }
                Err(e) => {
                    let previous = attempts.get(&commitment).copied();
                    let not_yet = claim::is_not_yet_claimable_error(e);
                    let state = claim::after_auto_claim_error(previous, block_height, not_yet);
                    warn!(target: LOG_TARGET, "L2 auto-claim failed, {state:?}: {e}");
                    state
                }
            };
            attempts.insert(commitment, state);
            state
        };
        if result.is_ok() || state == claim::AutoClaimAttempt::Failed {
            emit_state(sdk).await;
        }
    }
}

fn burn_proofs_dir() -> Result<std::path::PathBuf, TransactionError> {
    MinotariWalletManager::burn_proofs_dir().map_err(wallet_error)
}

async fn transaction_service() -> Result<TransactionServiceHandle, TransactionError> {
    INSTANCE
        .transactions
        .lock()
        .await
        .clone()
        .ok_or_else(|| TransactionError::Disabled("Layer 2 is not enabled".to_string()))
}

async fn account_monitor() -> Result<AccountMonitorHandle, TransactionError> {
    INSTANCE
        .monitor
        .lock()
        .await
        .clone()
        .ok_or_else(|| TransactionError::Disabled("Layer 2 is not enabled".to_string()))
}

async fn utxo_scanner() -> Result<UtxoScannerHandle, TransactionError> {
    INSTANCE
        .utxo_scanner
        .lock()
        .await
        .clone()
        .ok_or_else(|| TransactionError::Disabled("Layer 2 is not enabled".to_string()))
}

async fn refresh_accounts(
    sdk: &OotleSdk,
    monitor: &AccountMonitorHandle,
    scanner: &UtxoScannerHandle,
) -> Result<(), TransactionError> {
    let accounts_api = sdk.accounts_api();
    let total = accounts_api.count().map_err(wallet_error)?;
    let count = usize::try_from(total).map_err(wallet_error)?;
    let accounts = accounts_api.get_many(0, count).map_err(wallet_error)?;
    // Accounts refresh independently, like the monitor's own scan: one failure must not
    // hold back the rest. The first error is returned once every account has been tried.
    let mut first_err = None;
    for account in accounts {
        let component = *account.component_address();
        if let Err(e) = refresh_account(sdk, monitor, scanner, component).await {
            warn!(target: LOG_TARGET, "Could not refresh L2 account {component}: {e}");
            first_err.get_or_insert(e);
        }
    }
    first_err.map_or(Ok(()), Err)
}

async fn refresh_account(
    sdk: &OotleSdk,
    monitor: &AccountMonitorHandle,
    scanner: &UtxoScannerHandle,
    component: ComponentAddress,
) -> Result<(), TransactionError> {
    monitor
        .refresh_account(component)
        .await
        .map_err(wallet_error)?;
    let resources: std::collections::HashSet<_> = sdk
        .accounts_api()
        .get_associated_stealth_resources(&component)
        .map_err(wallet_error)?
        .into_iter()
        .chain(std::iter::once(STEALTH_TARI_RESOURCE_ADDRESS))
        .collect();
    for resource in resources {
        scanner
            .scan(component, resource)
            .await
            .map_err(wallet_error)?;
    }
    Ok(())
}

async fn started_sdk() -> Result<OotleSdk, TransactionError> {
    if INSTANCE.locked.load(Ordering::Relaxed) {
        return Err(TransactionError::Disabled(
            "Layer 2 is locked, unlock it with your PIN".to_string(),
        ));
    }
    INSTANCE.sdk.lock().await.clone().ok_or_else(not_started)
}

fn default_claim_public_key(sdk: &OotleSdk) -> Result<String, TransactionError> {
    let pair = sdk
        .key_manager_api()
        .derive_account_key_pair(0)
        .map_err(wallet_error)?;
    Ok(hex::encode(pair.public_key.as_bytes()))
}

fn parse_address(address: &str, network: OotleNetwork) -> Result<OotleAddress, TransactionError> {
    let invalid =
        |reason: String| TransactionError::InvalidAddress(format!("Invalid L2 address: {reason}"));
    let parsed = OotleAddress::from_str(address.trim()).map_err(|e| invalid(e.to_string()))?;
    if parsed.network() != network {
        return Err(invalid(format!(
            "it is for {}, not {network}",
            parsed.network()
        )));
    }
    parsed.validate().map_err(|e| invalid(e.to_string()))?;
    Ok(parsed)
}

/// Makes `store_dir` belong to the L1 wallet `l1_wallet_id`. The L2 seed is the L1 seed,
/// so a store left from another L1 wallet (seed words import) holds the wrong keys and is
/// deleted, as is a store with no owner on record (older build, or a delete cut short).
/// Returns whether it deleted one. Runs on every open, so a crash between the L1 import
/// and the next start still ends with the store gone. A store holding imported seed words
/// is kept as it is.
fn claim_store_for(store_dir: &Path, l1_wallet_id: &str) -> Result<bool, anyhow::Error> {
    let owner_file = store_dir.join(L1_WALLET_ID_FILE);
    let owner = std::fs::read_to_string(&owner_file).ok();
    if owner.as_deref() == Some(IMPORTED_SEED) {
        return Ok(false);
    }
    let reset = owner.as_deref() != Some(l1_wallet_id) && store_dir.join("wallet.sqlite").exists();
    if reset {
        std::fs::remove_dir_all(store_dir)?;
    }
    std::fs::create_dir_all(store_dir)?;
    std::fs::write(owner_file, l1_wallet_id)?;
    Ok(reset)
}

/// Opens (or creates) the store in `store_dir` and wraps it in the SDK. Does not touch
/// the network.
fn open_sdk(
    store_dir: &Path,
    network: Network,
    indexer_urls: Vec<Url>,
    password: &str,
) -> Result<OotleSdk, anyhow::Error> {
    std::fs::create_dir_all(store_dir)?;
    let store = SqliteWalletStore::try_open(store_dir.join("wallet.sqlite"))?;
    store.run_migrations()?;
    let config = WalletSdkConfig {
        network: ootle_network(network),
        override_keyring_password: Some(SafePassword::from(password)),
        // Spelled out: an upstream default change must not quietly downgrade to Trust.
        indexer_trust: IndexerTrust::Verify,
    };
    // The SDK starts on one of the indexers at random and fails over to the next.
    let indexer = IndexerRestApiNetworkInterface::init(indexer_urls)?;
    let sdk = OotleSdk::initialize_with_local_key_store(
        store,
        indexer,
        config,
        EpochBirthday::far_future(),
    )?;
    upsert_genesis_resources(&sdk)?;
    Ok(sdk)
}

/// Asks for the PIN to approve an L2 spend, showing the fee the dry run settled on.
async fn approve_l2_fee(
    app_handle: &AppHandle,
    pin_context: PinPromptContext,
    fee: u64,
) -> Result<(), anyhow::Error> {
    PinManager::get_validated_pin(app_handle, Some(pin_context.with_fee(fee)))
        .await
        .map(|_| ())
        .map_err(|e| anyhow::anyhow!("{e}"))
}

fn wallet_error(e: impl std::fmt::Display) -> TransactionError {
    TransactionError::WalletError(e.to_string())
}

/// The wallet's own account at `account` (a component address).
fn wallet_account(sdk: &OotleSdk, account: &str) -> Result<AccountWithAddress, TransactionError> {
    let component = ComponentAddress::from_str(account).map_err(wallet_error)?;
    sdk.accounts_api()
        .get_account_by_address(&component)
        .map_err(wallet_error)
}

fn ootle_network(network: Network) -> OotleNetwork {
    match network {
        Network::MainNet => OotleNetwork::MainNet,
        Network::StageNet => OotleNetwork::StageNet,
        Network::NextNet => OotleNetwork::NextNet,
        Network::LocalNet => OotleNetwork::LocalNet,
        Network::Igor => OotleNetwork::Igor,
        Network::Esmeralda => OotleNetwork::Esmeralda,
    }
}

/// The L1 seed as seed words the wallet SDK can restore from.
fn l2_seed_words(
    seed: &tari_common_types::seeds::cipher_seed::CipherSeed,
) -> Result<SeedWords, anyhow::Error> {
    Ok(seed.to_mnemonic(MnemonicLanguage::English, None)?)
}

/// The XTR and public identity resources every wallet knows about, copied from
/// tari_ootle_app_utilities::genesis_resources (which pulls in the engine).
fn upsert_genesis_resources(sdk: &OotleSdk) -> Result<(), anyhow::Error> {
    let symbol = if sdk.network().is_testnet() {
        "tTARI"
    } else {
        "TARI"
    };
    let xtr = Resource::new(
        ResourceType::Stealth,
        SubstateOwnerRule::None,
        ResourceAccessRules::new()
            .mintable(rule!(deny_all), LOCKED)
            .burnable(rule!(deny_all), LOCKED)
            .recallable(rule!(deny_all), LOCKED)
            .freezable(rule!(deny_all), LOCKED),
        Metadata::from([(TOKEN_SYMBOL, symbol)]),
        None,
        None,
        6,
        false,
    );
    let identity = Resource::new(
        ResourceType::NonFungible,
        SubstateOwnerRule::None,
        ResourceAccessRules::new(),
        Metadata::from([(TOKEN_SYMBOL, "ID".to_string())]),
        None,
        None,
        0,
        false,
    );
    let resources = sdk.resources_api();
    resources.upsert_resource(&STEALTH_TARI_RESOURCE_ADDRESS, &xtr)?;
    resources.upsert_resource(&PUBLIC_IDENTITY_RESOURCE_ADDRESS, &identity)?;
    Ok(())
}

/// Spawns the wallet services the way tari_walletd does, minus the template monitor
/// and the wasm optimizer. They run on the tracker of the wallet phase that found the
/// store so they stop with the L1 wallet.
async fn start_services(
    sdk: &OotleSdk,
    needs_recovery: bool,
    tracker: TaskTracker,
    mut phase_signal: PhaseSignal,
) -> Result<(), anyhow::Error> {
    INSTANCE
        .auto_claims
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clear();

    // The SDK services take the crates.io tari shutdown signal, so relay the phase's one to it.
    let shutdown = Shutdown::new();
    let signal = shutdown.to_signal();
    tracker.spawn(async move {
        phase_signal.wait().await;
        shutdown.trigger();
    });

    let notify = INSTANCE.notify.clone();
    let state_events_rx = notify.subscribe();
    let (transactions, handle) =
        TransactionService::new(notify.clone(), sdk.clone(), signal.clone());
    *INSTANCE.transactions.lock().await = Some(handle.clone());

    let network = Network::get_current_or_user_setting_or_default();
    let poll_wake = Arc::new(tokio::sync::Notify::new());
    let poll = network_stats::poll(sdk.clone(), handle, network, poll_wake.clone());
    spawn_service(&tracker, &signal, "network poller", poll);

    let (scanner, scanner_handle) =
        StealthUtxoScannerWorker::new(sdk.clone(), notify.clone()).spawn();
    *INSTANCE.utxo_scanner.lock().await = Some(scanner_handle.clone());
    let scanner_abort = scanner.abort_handle();
    let mut abort_signal = signal.clone();
    tracker.spawn(async move {
        abort_signal.wait().await;
        scanner_abort.abort();
    });
    spawn_service(&tracker, &signal, "utxo scanner", async { scanner.await? });

    let (monitor, monitor_handle) = AccountMonitor::new(
        notify.clone(),
        sdk.clone(),
        scanner_handle.clone(),
        signal.clone(),
    );
    let monitor = monitor
        .with_periodic_scan_interval(ACCOUNT_POLL_INTERVAL)
        .with_utxo_scan_interval(ACCOUNT_POLL_INTERVAL);
    *INSTANCE.monitor.lock().await = Some(monitor_handle.clone());
    spawn_service(&tracker, &signal, "account monitor", monitor.run());
    spawn_service(&tracker, &signal, "transaction service", transactions.run());

    let recovery = UtxoRecovery::new(sdk.clone()).with_notify(notify);
    let waker = scanner_handle.subscribe_notifications();
    spawn_service(&tracker, &signal, "utxo recovery", recovery.run(waker));

    let events = emit_state_on_events(sdk.clone(), state_events_rx);
    spawn_service(&tracker, &signal, "state events", events);

    if needs_recovery {
        let birthday = sdk.key_manager_api().get_cipher_seed_birthday_epoch()?;
        let scanner = AccountRecoveryService::new(
            sdk.clone(),
            monitor_handle,
            scanner_handle,
            RECOVERY_ABANDON_COUNT,
            birthday,
        );
        // Recovery adds the accounts (index 0 becomes the default) without an event.
        let sdk = sdk.clone();
        spawn_service(&tracker, &signal, "account recovery", async move {
            scanner.scan().await;
            emit_state(&sdk).await;
            poll_wake.notify_one();
            Ok(())
        });
    }
    Ok(())
}

/// Sends the whole L2 state to the frontend now and again whenever the wallet reports
/// an account, balance or transaction change, marks accepted burn claims claimed and
/// reports how tracked claims and sends ended.
async fn emit_state_on_events(
    sdk: OotleSdk,
    mut events: broadcast::Receiver<WalletEvent>,
) -> Result<(), anyhow::Error> {
    let proof_dir = MinotariWalletManager::burn_proofs_dir()?;
    // Claims and sends submitted before a restart or while events were missed are settled from
    // the wallet's own record of them.
    let status = |id| {
        let found = sdk.transaction_api().get(id);
        tari_ootle_common_types::optional::Optional::optional(found)
            .map(|tx| tx.map(|tx| tx.status))
            .map_err(anyhow::Error::from)
    };
    let settled = claim::reconcile_claims(&proof_dir, status);
    emit_state(&sdk).await;
    emit_results(settled).await;
    loop {
        match events.recv().await {
            Ok(
                WalletEvent::AuthLoginRequest(_)
                | WalletEvent::TransactionRequestCreated(_)
                | WalletEvent::UtxoRecoveryStarted(_),
            ) => {}
            // A claim's proof file moves before the state goes out, so the panel's burn
            // list refreshes with it gone.
            Ok(event) => {
                if let Err(e) = record_stealth_balance_event(&sdk, &event) {
                    error!(target: LOG_TARGET, "Could not record the L2 stealth balance change: {e}");
                }
                let result = claim::track_claim(&proof_dir, &event);
                emit_state(&sdk).await;
                emit_results(result).await;
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                let settled = claim::reconcile_claims(&proof_dir, status);
                emit_state(&sdk).await;
                emit_results(settled).await;
            }
            Err(broadcast::error::RecvError::Closed) => return Ok(()),
        }
    }
}

/// Record the balance before publishing state. The account monitor receives the same
/// broadcast independently and may process it after the frontend state listener.
fn record_stealth_balance_event(sdk: &OotleSdk, event: &WalletEvent) -> Result<(), anyhow::Error> {
    let (account, resource) = match event {
        WalletEvent::UtxoRecovered(e) => (e.account_address, *e.address.resource_address()),
        WalletEvent::UtxoSpent(e) => (e.account_address, *e.address.resource_address()),
        WalletEvent::UtxoBurnt(e) => (e.account_address, *e.address.resource_address()),
        _ => return Ok(()),
    };
    let accounts = sdk.accounts_api();
    let vault = accounts
        .get_vault_by_resource(&account, &resource)
        .optional()?;
    if vault
        .as_ref()
        .is_some_and(|v| !v.resource_type.is_stealth())
    {
        return Ok(());
    }
    let revealed = vault.map(|v| v.revealed_balance).unwrap_or_default();
    let confidential = sdk
        .stealth_outputs_api()
        .get_unspent_balance_for_account_resource(&account, &resource)?;
    accounts.record_resource_balance_change(
        account,
        resource,
        revealed,
        confidential,
        BalanceChangeSource::Scan,
    )?;
    Ok(())
}

/// Tells the frontend how tracked claims and sends ended. A claim rejected only because
/// the L2 hasn't seen the burn yet is retried on the next block rather than surfacing an error.
async fn emit_results(results: impl IntoIterator<Item = L2ClaimResult>) {
    for result in results {
        claim::record_claim_result(
            &mut INSTANCE
                .auto_claims
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            &result,
        );
        if result.not_yet_claimable {
            continue;
        }
        EventsEmitter::emit_l2_claim_result(result).await;
    }
}

async fn emit_state(sdk: &OotleSdk) {
    match state::build_state(sdk) {
        Ok(state) => EventsEmitter::emit_l2_wallet_state(state).await,
        Err(e) => error!(target: LOG_TARGET, "Could not read the L2 wallet state: {e}"),
    }
}

fn spawn_service(
    tracker: &TaskTracker,
    signal: &ShutdownSignal,
    name: &'static str,
    service: impl Future<Output = Result<(), anyhow::Error>> + Send + 'static,
) {
    let mut signal = signal.clone();
    tracker.spawn(async move {
        tokio::select! {
            result = service => match result {
                Ok(()) => info!(target: LOG_TARGET, "L2 {name} stopped"),
                Err(e) => error!(target: LOG_TARGET, "L2 {name} failed: {e}"),
            },
            _ = signal.wait() => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tari_ootle_wallet_sdk::models::{
        KeyBranch, KeyId, OutputStatus, StealthOutputModel, UtxoRecoveredEvent,
    };
    use tari_template_lib::types::{
        EncryptedData,
        crypto::{PedersenCommitmentBytes, RistrettoPublicKeyBytes, UtxoTag},
        stealth::SpendAuthorization,
    };

    #[tokio::test]
    async fn test_close_database_releases_enabled_store_and_holds_lifecycle() {
        let lifecycle = OotleWalletManager::lock_lifecycle().await;
        let dir = tempfile::tempdir().expect("temp dir");
        let store_dir = dir.path().join("ootle-wallet");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let mut sdk = open_sdk(&store_dir, Network::Esmeralda, vec![url], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("enabled seed");
        let shutdown = Shutdown::new();
        let (service, handle) =
            TransactionService::new(INSTANCE.notify.clone(), sdk.clone(), shutdown.to_signal());
        let (scanner_task, scanner_handle) =
            StealthUtxoScannerWorker::new(sdk.clone(), INSTANCE.notify.clone()).spawn();
        scanner_task.abort();
        drop(scanner_task.await);
        let (monitor, monitor_handle) = AccountMonitor::new(
            INSTANCE.notify.clone(),
            sdk.clone(),
            scanner_handle.clone(),
            shutdown.to_signal(),
        );
        // The wallet phase has stopped its services before reset closes the database.
        drop(monitor);
        drop(service);
        *INSTANCE.sdk.lock().await = Some(sdk);
        *INSTANCE.transactions.lock().await = Some(handle);
        *INSTANCE.monitor.lock().await = Some(monitor_handle);
        *INSTANCE.utxo_scanner.lock().await = Some(scanner_handle);

        #[cfg(target_os = "linux")]
        let has_open_store_file = || {
            std::fs::read_dir("/proc/self/fd")
                .expect("open file descriptors")
                .filter_map(Result::ok)
                .filter_map(|entry| std::fs::read_link(entry.path()).ok())
                .any(|path| path.starts_with(&store_dir))
        };
        #[cfg(target_os = "linux")]
        assert!(has_open_store_file());

        OotleWalletManager::close_database(&lifecycle).await;

        assert!(INSTANCE.sdk.lock().await.is_none());
        assert!(INSTANCE.transactions.lock().await.is_none());
        assert!(INSTANCE.monitor.lock().await.is_none());
        assert!(INSTANCE.utxo_scanner.lock().await.is_none());
        assert!(INSTANCE.lifecycle.try_lock().is_err());
        #[cfg(target_os = "linux")]
        assert!(!has_open_store_file());
        std::fs::remove_dir_all(&store_dir).expect("store released before removal on Windows");
        assert!(!store_dir.exists());
    }

    #[test]
    fn l2_seed_words_are_the_l1_seed_words() {
        let l1_seed = tari_common_types::seeds::cipher_seed::CipherSeed::random();
        let l1_words = tari_common_types::seeds::mnemonic::Mnemonic::to_mnemonic(
            &l1_seed,
            tari_common_types::seeds::mnemonic::MnemonicLanguage::English,
            None,
        )
        .expect("l1 words");
        let l2_words = l2_seed_words(&l1_seed).expect("l2 words");
        assert_eq!(l1_words.len(), l2_words.len());
        for i in 0..l1_words.len() {
            assert_eq!(l1_words.get_word(i).unwrap(), l2_words.get_word(i).unwrap());
        }
    }

    #[test]
    fn recovered_utxo_history_is_recorded_before_state_is_built() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let mut sdk = open_sdk(dir.path(), Network::Esmeralda, vec![url], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");
        let account = sdk
            .accounts_api()
            .create_next_account(Some("default"), true)
            .expect("account");
        let output = StealthOutputModel {
            owner_account: *account.component_address(),
            resource_address: STEALTH_TARI_RESOURCE_ADDRESS,
            commitment: PedersenCommitmentBytes::from_array([7; PedersenCommitmentBytes::length()]),
            value: 42,
            sender_public_nonce: RistrettoPublicKeyBytes::default(),
            view_only_key_id: KeyId::derived(KeyBranch::ViewOnlyKey, 0),
            owner_key_id: Some(KeyId::derived(KeyBranch::Account, 0)),
            encrypted_data: EncryptedData::try_from(vec![0; EncryptedData::min_size()])
                .expect("data"),
            tag_byte: UtxoTag::new(7),
            memo: None,
            auth: SpendAuthorization::Key(RistrettoPublicKeyBytes::default()),
            minimum_value_promise: 0,
            status: OutputStatus::Unspent,
            is_burnt: false,
            is_frozen: false,
            is_on_chain: true,
            is_condition_spendable: true,
            lock_id: None,
            proven_up: None,
            spent_version: None,
        };
        sdk.stealth_outputs_api()
            .upsert_utxo(&output)
            .expect("utxo");
        let event = WalletEvent::UtxoRecovered(UtxoRecoveredEvent {
            address: output.to_utxo_address(),
            account_address: *account.component_address(),
        });
        record_stealth_balance_event(&sdk, &event).expect("balance event");
        record_stealth_balance_event(&sdk, &event).expect("duplicate monitor event");
        let state = state::build_state(&sdk).expect("state");
        assert_eq!(state.accounts[0].balance.confidential, 42);
        assert_eq!(state.accounts[0].history.len(), 1);

        sdk.stealth_outputs_api()
            .mark_burnt(&output.to_utxo_address())
            .expect("burn");
        let burnt = WalletEvent::UtxoBurnt(tari_ootle_wallet_sdk::models::UtxoBurntEvent {
            address: output.to_utxo_address(),
            account_address: *account.component_address(),
        });
        record_stealth_balance_event(&sdk, &burnt).expect("burn balance event");
        let state = state::build_state(&sdk).expect("state after burn");
        assert_eq!(state.accounts[0].balance.confidential, 0);
        assert_eq!(state.accounts[0].history.len(), 2);
    }

    #[test]
    fn test_default_claim_public_key_matches_account_index_zero() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let mut sdk = open_sdk(dir.path(), Network::Esmeralda, vec![url], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");

        let key = default_claim_public_key(&sdk).expect("claim key");
        assert_eq!(key.len(), 64);
        assert_eq!(key, key.to_lowercase());
        // Read-only: asking twice gives the same key, the key index doesn't move.
        assert_eq!(default_claim_public_key(&sdk).expect("claim key"), key);

        // The account the wallet creates for key index 0 has exactly this public key.
        let account = sdk
            .accounts_api()
            .create_next_account(Some("default"), true)
            .expect("account");
        assert_eq!(
            account.account.owner_key_id,
            Some(KeyId::derived(KeyBranch::Account, 0))
        );
        let state = state::build_state(&sdk).expect("state");
        assert_eq!(state.accounts[0].public_key, key);
    }

    #[test]
    fn a_replaced_l1_wallet_leaves_l2_not_enabled() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store_dir = dir.path().join("esmeralda");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let enabled = |store_dir: &Path| {
            let sdk =
                open_sdk(store_dir, Network::Esmeralda, vec![url.clone()], "test").expect("sdk");
            sdk.config_api()
                .exists(ConfigKey::CipherSeed)
                .expect("exists")
        };

        assert!(!claim_store_for(&store_dir, "first").expect("claim"));
        let mut sdk =
            open_sdk(&store_dir, Network::Esmeralda, vec![url.clone()], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");
        drop(sdk);

        assert!(!claim_store_for(&store_dir, "first").expect("same wallet"));
        assert!(enabled(&store_dir));
        assert!(claim_store_for(&store_dir, "second").expect("replaced wallet"));
        assert!(!enabled(&store_dir));
        assert!(!claim_store_for(&store_dir, "second").expect("new owner"));
    }

    /// A store ootle v0.44 made (Universe 1.6.16 and 1.6.17): its seed still reads, and
    /// opening it rebuilds it from its own seed words onto the current schema.
    #[test]
    fn a_store_from_ootle_v0_44_is_rebuilt_from_its_seed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        // Built at runtime so the test values don't read as a leaked secret.
        let secret = ["install", "secret"].concat();
        let pin = ["test", "pin"].concat();
        let password = store_password(&secret, &pin);
        let words_of = |sdk: &mut OotleSdk| {
            let words = sdk.load_seed_words().expect("load").expect("words");
            words.join(" ").reveal().clone()
        };

        // A seed made by the current wallet, to put into a v0.44 store.
        let new_dir = dir.path().join("new");
        let mut sdk =
            open_sdk(&new_dir, Network::Esmeralda, vec![url.clone()], &password).expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");
        let words = words_of(&mut sdk);
        drop(sdk);

        let store_dir = dir.path().join("esmeralda");
        std::fs::create_dir_all(&store_dir).expect("dir");
        let conn = Connection::open(store_dir.join("wallet.sqlite")).expect("db");
        // What of v0.44's schema the rebuild reads: its 14 migration records (only the
        // first is still known to the SDK), the config table, and no `trusted_validator_sets`.
        conn.execute_batch(
            "CREATE TABLE __diesel_schema_migrations (
                 version VARCHAR(50) PRIMARY KEY NOT NULL,
                 run_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP);
             INSERT INTO __diesel_schema_migrations (version) VALUES
                 ('20230208122514'),
                 ('20260223081528'),
                 ('20260226054039'),
                 ('20260303065935'),
                 ('20260410120000'),
                 ('20260512090000'),
                 ('20260522100000'),
                 ('20260529100000'),
                 ('20260618160000'),
                 ('20260625150000'),
                 ('20260701143000'),
                 ('20260709120000'),
                 ('20260715100000'),
                 ('20260923000000');
             CREATE TABLE config (
                 id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
                 key TEXT NOT NULL,
                 value TEXT NOT NULL,
                 is_encrypted BOOLEAN NOT NULL,
                 created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
                 updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP);
             CREATE UNIQUE INDEX config_uniq_key ON config (key);",
        )
        .expect("the v0.44 schema");
        conn.execute(
            "ATTACH DATABASE ?1 AS new",
            [new_dir.join("wallet.sqlite").to_string_lossy()],
        )
        .expect("attach");
        conn.execute("INSERT INTO config SELECT * FROM new.config", [])
            .expect("the seed");
        drop(conn);
        std::fs::write(store_dir.join(L1_WALLET_ID_FILE), "owner").expect("owner");
        assert!(has_old_schema(&store_dir).expect("schema"));

        let seed = stored_seed(&store_dir)
            .expect("read")
            .expect("the seed reads from the v0.44 schema");
        let mut sdk = open_enabled_store(
            &store_dir,
            Network::Esmeralda,
            vec![url],
            &seed,
            &secret,
            &pin,
            None,
        )
        .expect("rebuilt and opened");
        assert_eq!(words_of(&mut sdk), words);
        drop(sdk);
        assert!(!has_old_schema(&store_dir).expect("schema"));
        assert_eq!(
            std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).expect("owner"),
            "owner"
        );
        assert!(!store_dir.with_extension("old").exists());
    }

    #[test]
    fn a_failed_restore_keeps_the_old_store() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store_dir = dir.path().join("esmeralda");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let stored_words = |store_dir: &Path| {
            let mut sdk =
                open_sdk(store_dir, Network::Esmeralda, vec![url.clone()], "test").expect("sdk");
            sdk.load_seed_words()
                .expect("load")
                .map(|w| w.join(" ").reveal().clone())
        };
        let owner = |store_dir: &Path| {
            std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).expect("owner")
        };
        let words = |seed: CipherSeed| {
            seed.to_mnemonic(MnemonicLanguage::English, None)
                .expect("words")
        };
        let restore = |words: &SeedWords, owner: &str| {
            restore_store(
                &store_dir,
                Network::Esmeralda,
                vec![url.clone()],
                "test",
                words,
                owner,
            )
        };

        let old = words(CipherSeed::random());
        restore(&old, "first").expect("first store");

        // Fails after the new store's database exists, at seed initialisation.
        let mut bad = SeedWords::new(vec![]);
        bad.push("notaseedword".to_string());
        assert!(restore(&bad, IMPORTED_SEED).is_err());
        assert_eq!(
            stored_words(&store_dir),
            Some(old.join(" ").reveal().clone())
        );
        assert_eq!(owner(&store_dir), "first");
        assert!(!store_dir.with_extension("old").exists());

        let new = words(CipherSeed::random());
        restore(&new, IMPORTED_SEED).expect("good restore");
        assert_eq!(
            stored_words(&store_dir),
            Some(new.join(" ").reveal().clone())
        );
        assert_eq!(owner(&store_dir), IMPORTED_SEED);
        assert!(!store_dir.with_extension("old").exists());
    }

    #[test]
    fn a_swap_cut_short_is_settled_on_open() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store_dir = dir.path().join("esmeralda");
        let old_dir = store_dir.with_extension("old");
        let write = |dir: &Path, file: &str, text: &str| {
            std::fs::create_dir_all(dir).expect("dir");
            std::fs::write(dir.join(file), text).expect("write");
        };
        let read = |file: &str| std::fs::read_to_string(store_dir.join(file)).ok();

        // Nothing to settle.
        recover_store_swap(&store_dir).expect("no swap");
        assert!(!store_dir.exists());

        // Cut short after the new database was created but before the owner file.
        write(&old_dir, L1_WALLET_ID_FILE, "old");
        write(&old_dir, "wallet.sqlite", "old db");
        write(&store_dir, "wallet.sqlite", "half built");
        recover_store_swap(&store_dir).expect("roll back");
        assert_eq!(read(L1_WALLET_ID_FILE).as_deref(), Some("old"));
        assert_eq!(read("wallet.sqlite").as_deref(), Some("old db"));
        assert!(!old_dir.exists());

        // Cut short before the new store dir existed.
        std::fs::rename(&store_dir, &old_dir).expect("move aside");
        recover_store_swap(&store_dir).expect("roll back");
        assert_eq!(read("wallet.sqlite").as_deref(), Some("old db"));
        assert!(!old_dir.exists());

        // Cut short after the owner file, only the cleanup was lost.
        write(&old_dir, "wallet.sqlite", "stale");
        write(&store_dir, L1_WALLET_ID_FILE, "new");
        recover_store_swap(&store_dir).expect("finish");
        assert_eq!(read(L1_WALLET_ID_FILE).as_deref(), Some("new"));
        assert!(!old_dir.exists());
    }

    #[test]
    fn imported_seed_words_replace_the_seed_and_survive_an_l1_wallet_change() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store_dir = dir.path().join("esmeralda");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let stored_words = |store_dir: &Path| {
            let mut sdk =
                open_sdk(store_dir, Network::Esmeralda, vec![url.clone()], "test").expect("sdk");
            sdk.load_seed_words()
                .expect("load")
                .map(|w| w.join(" ").reveal().clone())
        };
        let owner = |store_dir: &Path| {
            std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).expect("owner")
        };

        assert!(!claim_store_for(&store_dir, "first").expect("claim"));
        let mut sdk =
            open_sdk(&store_dir, Network::Esmeralda, vec![url.clone()], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");
        let old = sdk.load_seed_words().expect("load").expect("words");
        drop(sdk);

        let typed: Vec<String> = CipherSeed::random()
            .to_mnemonic(MnemonicLanguage::English, None)
            .expect("words")
            .join(" ")
            .reveal()
            .split(' ')
            .map(|w| format!(" {w} "))
            .collect();
        let mut bad = typed.clone();
        bad.swap(0, 1);
        assert!(parse_seed_words(&bad).is_err());
        assert!(parse_seed_words(&typed[1..]).is_err());
        let new = parse_seed_words(&typed).expect("valid words");
        assert_ne!(old.join(" ").reveal(), new.join(" ").reveal());

        restore_store(
            &store_dir,
            Network::Esmeralda,
            vec![url.clone()],
            "test",
            &new,
            IMPORTED_SEED,
        )
        .expect("import over a seeded store");
        assert_eq!(
            stored_words(&store_dir),
            Some(new.join(" ").reveal().clone())
        );
        assert!(!claim_store_for(&store_dir, "second").expect("l1 wallet changed"));
        assert_eq!(owner(&store_dir), IMPORTED_SEED);
        assert_eq!(
            stored_words(&store_dir),
            Some(new.join(" ").reveal().clone())
        );

        // Back on the L1 seed the store follows the L1 wallet again.
        restore_store(
            &store_dir,
            Network::Esmeralda,
            vec![url.clone()],
            "test",
            &old,
            "second",
        )
        .expect("use l1 seed");
        assert!(!claim_store_for(&store_dir, "second").expect("same wallet"));
        assert_eq!(
            stored_words(&store_dir),
            Some(old.join(" ").reveal().clone())
        );
        assert!(claim_store_for(&store_dir, "third").expect("replaced wallet"));
        assert_eq!(stored_words(&store_dir), None);
        assert_eq!(owner(&store_dir), "third");
    }

    #[test]
    fn a_keyring_only_store_moves_onto_the_secret_and_pin_and_a_pin_only_one_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        // Built at runtime so the test values don't read as a leaked secret.
        let secret = ["install", "secret"].concat();
        let pin = ["test", "pin"].concat();
        let password = store_password(&secret, &pin);
        let words_of = |sdk: &mut OotleSdk| {
            let words = sdk.load_seed_words().expect("load").expect("words");
            words.join(" ").reveal().clone()
        };

        // A store encrypted with `legacy`, marked imported, and its seed.
        let legacy_store = |name: &str, legacy: &str| {
            let store_dir = dir.path().join(name);
            assert!(stored_seed(&store_dir).expect("no store").is_none());
            let mut sdk =
                open_sdk(&store_dir, Network::Esmeralda, vec![url.clone()], legacy).expect("sdk");
            assert!(stored_seed(&store_dir).expect("empty store").is_none());
            sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
                .expect("seed");
            let words = words_of(&mut sdk);
            drop(sdk);
            std::fs::write(store_dir.join(L1_WALLET_ID_FILE), IMPORTED_SEED).expect("owner");
            let seed = stored_seed(&store_dir).expect("read").expect("seed");
            (store_dir, words, seed)
        };

        // A PIN-only store is an offline brute force target, so it is not migrated.
        let (store_dir, _, seed) = legacy_store("pin", &pin);
        assert!(
            open_enabled_store(
                &store_dir,
                Network::Esmeralda,
                vec![url.clone()],
                &seed,
                &secret,
                &pin,
                None
            )
            .is_err()
        );
        let seed = stored_seed(&store_dir).expect("read").expect("seed");
        assert!(decipher_words(&seed, &pin).expect("decipher").is_some());

        let (store_dir, words, seed) = legacy_store("keyring", &secret);
        let open = |seed: &[u8], secret: &str, pin: &str| {
            open_enabled_store(
                &store_dir,
                Network::Esmeralda,
                vec![url.clone()],
                seed,
                secret,
                pin,
                None,
            )
        };

        // With neither the secret nor the PIN that encrypted it, the store is left alone.
        assert!(open(&seed, "other", "other").is_err());
        let seed = stored_seed(&store_dir).expect("read").expect("seed");
        assert!(decipher_words(&seed, &secret).expect("decipher").is_some());

        let mut sdk = open(&seed, &secret, &pin).expect("moved onto secret and pin");
        assert_eq!(words_of(&mut sdk), words);
        drop(sdk);
        assert_eq!(
            std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).expect("owner"),
            IMPORTED_SEED
        );
        let seed = stored_seed(&store_dir).expect("read").expect("seed");
        assert!(
            decipher_words(&seed, &password)
                .expect("decipher")
                .is_some()
        );
        assert!(decipher_words(&seed, &secret).expect("decipher").is_none());
        assert!(decipher_words(&seed, &pin).expect("decipher").is_none());
        // Moved once, it opens directly and the wrong PIN doesn't.
        open(&seed, &secret, &pin).expect("opens with secret and pin");
        assert!(open(&seed, &secret, "other").is_err());
    }

    #[test]
    fn a_store_no_password_opens_is_rebuilt_from_the_l1_seed_unless_imported() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let secret = ["install", "secret"].concat();
        let pin = ["test", "pin"].concat();
        let words_text = |words: &SeedWords| words.join(" ").reveal().clone();
        // A store whose keyring entry is gone: encrypted under a secret no one has any more.
        let lost_store = |name: &str, owner: &str| {
            let store_dir = dir.path().join(name);
            let mut sdk =
                open_sdk(&store_dir, Network::Esmeralda, vec![url.clone()], "lost").expect("sdk");
            sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
                .expect("seed");
            drop(sdk);
            std::fs::write(store_dir.join(L1_WALLET_ID_FILE), owner).expect("owner");
            let seed = stored_seed(&store_dir).expect("read").expect("seed");
            (store_dir, seed)
        };
        let l1_seed = tari_common_types::seeds::cipher_seed::CipherSeed::random();
        let l1_words = l2_seed_words(&l1_seed).expect("l1 words");

        let (store_dir, seed) = lost_store("l1", "wallet-1");
        let mut sdk = open_enabled_store(
            &store_dir,
            Network::Esmeralda,
            vec![url.clone()],
            &seed,
            &secret,
            &pin,
            Some(&l1_words),
        )
        .expect("rebuilt from the l1 seed");
        let words = sdk.load_seed_words().expect("load").expect("words");
        assert_eq!(words_text(&words), words_text(&l1_words));
        drop(sdk);
        assert_eq!(
            std::fs::read_to_string(store_dir.join(L1_WALLET_ID_FILE)).expect("owner"),
            "wallet-1"
        );
        let seed = stored_seed(&store_dir).expect("read").expect("seed");
        assert!(
            decipher_words(&seed, &store_password(&secret, &pin))
                .expect("decipher")
                .is_some()
        );

        let (store_dir, seed) = lost_store("imported", IMPORTED_SEED);
        assert!(
            open_enabled_store(
                &store_dir,
                Network::Esmeralda,
                vec![url.clone()],
                &seed,
                &secret,
                &pin,
                None,
            )
            .is_err()
        );
        assert_eq!(
            stored_seed(&store_dir).expect("read").expect("seed"),
            seed,
            "an imported store nobody opens is left alone"
        );
    }

    #[tokio::test]
    async fn a_forgotten_pin_reset_reaches_the_store_on_disk_before_the_phase_found_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let l1_seed = tari_common_types::seeds::cipher_seed::CipherSeed::random();
        // Not UTF-8, so the reset fails at the PIN, which comes right after the store is
        // read and before the OS keyring is touched. Ok here would mean the store was skipped.
        let mut pin = tari_utilities::SafePassword::from("");
        pin.reveal_mut().push(0xff);

        // No store on disk: nothing to move.
        assert!(
            OotleWalletManager::reset_forgotten_pin(dir.path(), &l1_seed, &pin)
                .await
                .is_ok()
        );

        let store_dir = l2_store_dir(
            dir.path(),
            Network::get_current_or_user_setting_or_default(),
        );
        let mut sdk = open_sdk(&store_dir, Network::Esmeralda, vec![url], "old").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");
        drop(sdk);
        assert!(INSTANCE.store_dir.lock().await.is_none());
        assert!(
            OotleWalletManager::reset_forgotten_pin(dir.path(), &l1_seed, &pin)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn unlock_is_refused_once_the_phase_that_found_the_store_stopped() {
        let shutdown = tari_shutdown::Shutdown::new();
        let signal = shutdown.to_signal();
        shutdown.trigger();
        *INSTANCE.lifecycle.lock().await = Some((TaskTracker::new(), signal));
        let pin = tari_utilities::SafePassword::from(["test", "pin"].concat());
        assert!(matches!(
            open_and_start(&pin).await,
            Err(TransactionError::Disabled(_))
        ));
        *INSTANCE.lifecycle.lock().await = None;
        assert!(matches!(
            open_and_start(&pin).await,
            Err(TransactionError::Disabled(_))
        ));
    }

    #[test]
    fn parse_address_takes_only_valid_addresses_for_this_network() {
        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let mut sdk = open_sdk(dir.path(), Network::Esmeralda, vec![url], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");
        sdk.accounts_api()
            .create_next_account(Some("default"), true)
            .expect("account");
        let state = state::build_state(&sdk).expect("state");
        let address = state.accounts[0].address.clone();

        let parsed = parse_address(&format!(" {address} "), OotleNetwork::Esmeralda);
        assert_eq!(parsed.expect("valid").to_string(), address);
        assert!(matches!(
            parse_address(&address, OotleNetwork::MainNet),
            Err(TransactionError::InvalidAddress(_))
        ));
        let mut typo = address.clone();
        typo.pop();
        for bad in ["", "not an address", typo.as_str()] {
            assert!(matches!(
                parse_address(bad, OotleNetwork::Esmeralda),
                Err(TransactionError::InvalidAddress(_))
            ));
        }
    }

    #[tokio::test]
    async fn refresh_accounts_checks_every_account_and_reports_stopped_services() {
        assert!(ACCOUNT_POLL_INTERVAL <= std::time::Duration::from_secs(60));

        let dir = tempfile::tempdir().expect("temp dir");
        let url = Url::parse("http://127.0.0.1:1").expect("url");
        let mut sdk = open_sdk(dir.path(), Network::Esmeralda, vec![url], "test").expect("sdk");
        sdk.initialize_cipher_seed(CipherSeedRestore::CreateNewIfRequired)
            .expect("seed");

        let shutdown = Shutdown::new();
        let (scanner_task, scanner_handle) =
            StealthUtxoScannerWorker::new(sdk.clone(), INSTANCE.notify.clone()).spawn();
        scanner_task.abort();
        drop(scanner_task.await);
        let (monitor, monitor_handle) = AccountMonitor::new(
            INSTANCE.notify.clone(),
            sdk.clone(),
            scanner_handle.clone(),
            shutdown.to_signal(),
        );
        drop(monitor);

        // No accounts yet: refresh succeeds without hitting stopped services.
        assert!(
            refresh_accounts(&sdk, &monitor_handle, &scanner_handle)
                .await
                .is_ok()
        );

        // With an account present, refresh asks the monitor and surfaces service shutdown.
        sdk.accounts_api()
            .create_next_account(Some("default"), true)
            .expect("account");
        assert!(matches!(
            refresh_accounts(&sdk, &monitor_handle, &scanner_handle).await,
            Err(TransactionError::WalletError(_))
        ));
    }
}
