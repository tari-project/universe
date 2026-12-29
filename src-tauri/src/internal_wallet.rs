// Copyright 2024. The Tari Project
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

use anyhow::anyhow;
use monero_address_creator::Seed as MoneroSeed;
use monero_address_creator::network::Mainnet;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tari_common::configuration::Network;
use tari_common_types::seeds::cipher_seed::CipherSeed;
use tari_common_types::seeds::mnemonic::Mnemonic;
use tari_common_types::seeds::seed_words::SeedWords;
use tari_common_types::tari_address::{TariAddress, TariAddressFeatures};
use tari_transaction_components::key_manager::wallet_types::{SeedWordsWallet, WalletType};
use tari_transaction_components::key_manager::{
    KeyManager, SecretTransactionKeyManagerInterface, TransactionKeyManagerInterface,
};
use tari_utilities::encoding::MBase58;
use tari_utilities::message_format::MessageFormat;
use tari_utilities::{Hidden, SafePassword};
use tauri::{AppHandle, Manager};
use tauri_plugin_sentry::sentry;
use tokio::fs;
use tokio::sync::{OnceCell, RwLock};

use tari_utilities::hex::Hex;
use zeroize::Zeroizing;

use crate::LOG_TARGET_APP_LOGIC;
use crate::configs::config_ui::ConfigUI;
use crate::configs::config_wallet::{ConfigWallet, ConfigWalletContent, WALLET_VERSION, WalletId};
use crate::configs::trait_config::ConfigImpl;
use crate::consts::DEFAULT_MONERO_ADDRESS;
use crate::credential_manager::{
    Credential, CredentialError, CredentialManager, LegacyCredential, LegacyCredentialManager,
};
use crate::events::{
    CriticalProblemPayload, OrphanedWalletCandidate, OrphanedWalletRecoveryPayload,
    PinPromptContext,
};
use crate::events_emitter::EventsEmitter;
use crate::mining::pools::PoolManagerInterfaceTrait;
use crate::mining::pools::cpu_pool_manager::CpuPoolManager;
use crate::mining::pools::gpu_pool_manager::GpuPoolManager;
use crate::pin::{PinLockerState, PinManager};
use crate::utils::{cryptography, rand_utils};
use crate::wallet::minotari_wallet::MinotariWalletManager;

/// The pinned monero-address-creator can reject random word triples when their
/// decoded index does not fit in u32. Retry with fresh entropy before giving up.
fn generate_monero_seed() -> Result<MoneroSeed, anyhow::Error> {
    let mut attempts = 0;
    loop {
        attempts += 1;
        match MoneroSeed::generate() {
            Ok(seed) => return Ok(seed),
            Err(e) if attempts == 8 => return Err(e.into()),
            Err(_) => {}
        }
    }
}

/// The create-PIN dialog of prompt `id` stays open until it hears how setting the PIN went:
/// it shows success on `PinCreated` and closes on `ClosePinDialog`.
async fn report_created_pin(id: u64, result: &Result<(), anyhow::Error>) {
    if result.is_ok() {
        EventsEmitter::emit_pin_created(id).await;
    } else {
        EventsEmitter::emit_close_pin_dialog(id).await;
    }
}

/// The wallet's view private key, in hex.
///
/// The key has to keep living in `config_wallet.json` as a plain hex string, so
/// `Serialize`/`Deserialize` stay transparent and the on-disk shape is exactly
/// what it was before. Only `Debug`/`Display` are masked, so the key can never
/// be written to a log line or a telemetry payload through a `{:?}` formatter.
/// The value is held in a `tari_utilities::Hidden` so it is zeroized on drop as
/// well, matching how the seeds are handled on `InternalWallet`.
///
/// `Hidden` is not used directly on the field because `Hidden` only implements
/// `Deserialize`; serialization is left to the caller by design.
#[derive(Clone, Deserialize)]
#[serde(transparent)]
pub struct ViewPrivateKeyHex(Hidden<String>);

impl ViewPrivateKeyHex {
    pub fn new(view_private_key_hex: String) -> Self {
        ViewPrivateKeyHex(Hidden::hide(view_private_key_hex))
    }

    /// Read the key. Callers must keep it out of logs and telemetry.
    pub fn reveal(&self) -> &str {
        self.0.reveal().as_str()
    }
}

impl From<String> for ViewPrivateKeyHex {
    fn from(view_private_key_hex: String) -> Self {
        ViewPrivateKeyHex::new(view_private_key_hex)
    }
}

/// Transparent serialization: the config file keeps the plain hex string.
impl Serialize for ViewPrivateKeyHex {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.reveal())
    }
}

impl std::fmt::Debug for ViewPrivateKeyHex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl std::fmt::Display for ViewPrivateKeyHex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TariWalletDetails {
    pub id: WalletId,
    pub tari_address: TariAddress,
    pub wallet_birthday: u16,
    pub view_private_key_hex: ViewPrivateKeyHex,
    pub spend_public_key_hex: String,
}

/// Held across every read-then-write of the Monero credential, so the cipher upgrade can't
/// write an old blob over one a PIN recovery or wallet change has just replaced.
static MONERO_CREDENTIAL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// Set once the Monero credential is known not to need `upgrade_monero_seed_cipher`, which
/// keeps later PIN entries off the keyring.
static MONERO_CIPHER_CURRENT: AtomicBool = AtomicBool::new(false);
/// Set when setup refused to create a wallet with a problem the dialog offers start fresh for.
/// Start fresh overwrites the Monero seed, so it only runs after one of those refusals.
static START_FRESH_OFFERED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone)]
pub struct InternalWallet {
    tari_address_type: TariAddressType,
    encrypted_tari_seed: Hidden<Option<Vec<u8>>>,
    encrypted_monero_seed: Hidden<Option<Vec<u8>>>,
    monero_address: String,
    // Only for an external(seedless) wallet
    external_tari_address: Option<TariAddress>,
    // Only for an owned(with seed) wallet
    tari_wallet_details: Option<TariWalletDetails>,
}

static INSTANCE: OnceCell<RwLock<InternalWallet>> = OnceCell::const_new();

impl InternalWallet {
    /// The global wallet, or an error when initialization has not run or failed. Callers reached
    /// by telemetry, mining and the setup phases run regardless of wallet init, so this must not
    /// panic.
    pub fn current() -> Result<&'static RwLock<InternalWallet>, anyhow::Error> {
        INSTANCE
            .get()
            .ok_or_else(|| anyhow!("InternalWallet is not initialized"))
    }

    pub fn is_initialized() -> bool {
        INSTANCE.get().is_some()
    }

    async fn set_current(new_internal_wallet: InternalWallet) -> Result<(), anyhow::Error> {
        if INSTANCE.get().is_some() {
            // INSTANCE has been initialized
            let mut internal_wallet_guard = InternalWallet::current()?.write().await;
            *internal_wallet_guard = new_internal_wallet;
        } else {
            INSTANCE
                .set(RwLock::new(new_internal_wallet))
                .map_err(|_| anyhow!("InternalWallet already initialized"))?;
        }
        Ok(())
    }

    pub async fn is_internal() -> bool {
        let Ok(instance) = InternalWallet::current() else {
            return false;
        };
        let internal_wallet_guard = instance.read().await;
        matches!(
            internal_wallet_guard.tari_address_type,
            TariAddressType::Internal
        )
    }

    pub async fn initialize_seedless(
        new_external_tari_address: Option<TariAddress>,
    ) -> Result<(), anyhow::Error> {
        if let Some(external_tari_address) = new_external_tari_address {
            ConfigWallet::update_field(
                ConfigWalletContent::select_external_tari_address,
                external_tari_address.clone(),
            )
            .await?;
        }

        let wallet_config = ConfigWallet::content().await;
        let external_tari_address = wallet_config.selected_external_tari_address().clone();
        if external_tari_address.is_none() {
            return Err(anyhow::anyhow!(
                "External Tari Address not defined when initializing Seedless InternalWallet"
            ));
        }

        let monero_address = wallet_config.monero_address().clone();
        let mut monero_seed_binary = None;
        if monero_address.is_empty() {
            let monero_seed = generate_monero_seed()?;
            monero_seed_binary = Some(InternalWallet::add_monero_wallet(monero_seed).await?);
        };

        let internal_wallet = InternalWallet {
            tari_address_type: TariAddressType::External,
            external_tari_address,
            monero_address,
            encrypted_monero_seed: Hidden::hide(monero_seed_binary),
            encrypted_tari_seed: Hidden::hide(None),
            tari_wallet_details: None,
        };

        internal_wallet.post_init().await
    }

    /** Ensures wallet config contains everything needed to initialize the wallet - returns false when impossible */
    pub async fn validate_wallet_config_for_seed(
        app_handle: &AppHandle,
        wallet_config: &ConfigWalletContent,
    ) -> Result<bool, anyhow::Error> {
        if *wallet_config.version_counter() < WALLET_VERSION {
            log::info!(target: LOG_TARGET_APP_LOGIC, "Wallet config version is outdated, migration needed");
            return Ok(false);
        }
        // Latest version confirmed

        if wallet_config.tari_wallets().is_empty()
            && wallet_config.selected_external_tari_address().is_none()
        {
            log::error!(target: LOG_TARGET_APP_LOGIC, "No Tari wallets found");
            // In case of no wallets found, return falls to trigger migration or new wallet creation
            return Ok(false);
        }
        // An owned tari wallet id found

        // Exactly one keyring read per startup, here: the probe when the details are cached, the
        // backfill's own read when they are not. Never both.
        if let Some(wallet_id) = wallet_config.tari_wallets().first() {
            if wallet_config.tari_wallet_details().is_some() {
                // The cached details make the keyring unnecessary for startup, so without this
                // read a missing seed stays invisible until the user first spends.
                InternalWallet::probe_tari_credential(wallet_id.clone()).await?;
            } else {
                // Rebuild the details from the stored seed, reporting an unreadable credential
                // exactly as the probe does.
                let tari_seed_binary = InternalWallet::probe_tari_credential(wallet_id.clone())
                    .await?
                    .encrypted_seed;
                // With a PIN set the stored blob is enciphered, and the unauthenticated
                // `from_binary` would decode it into a garbage seed whose details are then
                // persisted and become what every later proof compares against.
                let tari_cipher_seed = if PinManager::pin_locked().await {
                    let pin_password = match take_recovery_pin() {
                        Some(pin) => pin,
                        None => {
                            PinManager::get_validated_pin(
                                app_handle,
                                Some(PinPromptContext::RestoreWalletDetails),
                            )
                            .await?
                        }
                    };
                    CipherSeed::from_enciphered_bytes(&tari_seed_binary, Some(pin_password))
                        .map_err(|_| anyhow!("Wrong PIN entered!"))?
                } else {
                    decode_plain_seed(&tari_seed_binary)?
                };

                let tari_wallet_details =
                    InternalWallet::get_tari_wallet_details(wallet_id.clone(), tari_cipher_seed)
                        .await?;
                ConfigWallet::update_field(
                    ConfigWalletContent::set_tari_wallet_details,
                    Some(tari_wallet_details),
                )
                .await?;
            }
        }

        Ok(true)
    }

    pub async fn initialize_with_seed(app_handle: &tauri::AppHandle) -> Result<(), anyhow::Error> {
        let mut wallet_config = ConfigWallet::content().await;
        // An unreadable config was moved aside and replaced with defaults. Rebuild it from the
        // moved-aside file before concluding that no wallet exists here.
        if wallet_config.tari_wallets().is_empty()
            && restore_wallet_config_from_moved_aside().await?
        {
            wallet_config = ConfigWallet::content().await;
        }

        let internal_wallet =
            if InternalWallet::validate_wallet_config_for_seed(app_handle, &wallet_config).await? {
                InternalWallet::load_latest_version(app_handle, wallet_config).await?
            } else {
                let monero_address = wallet_config.monero_address().clone();
                let app_config_dir = app_handle
                    .path()
                    .app_config_dir()
                    .map_err(|e| anyhow!("Couldn't get application config directory: {e}"))?;

                let old_wallet_config = get_old_wallet_config(&app_config_dir).await?;
                if let Some(old_wallet_config) = old_wallet_config {
                    // Migrate old wallet config. The details come from the decrypted legacy
                    // seed, so the stored blob is never decoded again here: with a PIN set it is
                    // enciphered and `from_binary` would not authenticate it.
                    let (tari_wallet_details, tari_seed_binary, monero_seed_binary) =
                        InternalWallet::migrate(app_handle, &app_config_dir, old_wallet_config)
                            .await?;

                    InternalWallet {
                        tari_address_type: TariAddressType::Internal,
                        encrypted_tari_seed: Hidden::hide(Some(tari_seed_binary)),
                        encrypted_monero_seed: Hidden::hide(monero_seed_binary),
                        monero_address,
                        external_tari_address: None,
                        tari_wallet_details: Some(tari_wallet_details),
                    }
                } else {
                    refuse_if_previous_wallet_evident(&app_config_dir)?;
                    refuse_if_orphaned_wallet_credentials_found().await?;
                    // Checked before anything is persisted: a new Tari wallet written to the
                    // config and then a Monero failure leaves a config the next launch cannot
                    // load. A custom Monero address generates no seed, so it still passes.
                    if monero_address.is_empty() && monero_credential_exists().await {
                        return Err(monero_keys_found_problem());
                    }

                    // Create new wallet
                    let tari_seed = CipherSeed::random();
                    let (tari_wallet_details, tari_seed_binary) =
                        InternalWallet::add_tari_wallet(app_handle, tari_seed, None).await?;

                    let mut monero_seed_binary = None;
                    if monero_address.is_empty() {
                        let monero_seed = generate_monero_seed()?;
                        monero_seed_binary =
                            Some(InternalWallet::add_monero_wallet(monero_seed).await?);
                    };

                    InternalWallet {
                        tari_address_type: TariAddressType::Internal,
                        encrypted_tari_seed: Hidden::hide(Some(tari_seed_binary)),
                        encrypted_monero_seed: Hidden::hide(monero_seed_binary),
                        monero_address,
                        external_tari_address: None,
                        tari_wallet_details: Some(tari_wallet_details),
                    }
                }
            };

        internal_wallet.post_init().await
    }

    // Handle all side effects here
    async fn post_init(&self) -> Result<(), anyhow::Error> {
        InternalWallet::set_current(self.clone()).await?;
        START_FRESH_OFFERED.store(false, Ordering::SeqCst);
        clear_orphaned_wallet_recovery_state().await;

        MinotariWalletManager::handle_side_effects_after_wallet_import(
            self.tari_address_type.clone(),
        )
        .await?;

        ConfigUI::handle_wallet_type_update(self.tari_address_type.clone()).await?;
        EventsEmitter::emit_selected_tari_address_changed(
            self.extract_tari_address(),
            self.tari_address_type.clone(),
        )
        .await;

        CpuPoolManager::handle_wallet_address_change(self.extract_tari_address()).await;
        GpuPoolManager::handle_wallet_address_change(self.extract_tari_address()).await;

        log::info!(
            "Wallet with {} address initialized successfully",
            self.tari_address_type.clone()
        );
        Ok(())
    }

    // ** Getters

    pub async fn tari_address() -> Result<TariAddress, anyhow::Error> {
        let internal_wallet_guard = InternalWallet::current()?.read().await;
        Ok(internal_wallet_guard.extract_tari_address().clone())
    }
    fn extract_tari_address(&self) -> &TariAddress {
        if let Some(ref external_tari_address) = self.external_tari_address {
            external_tari_address
        } else if let Some(ref details) = self.tari_wallet_details {
            &details.tari_address
        } else {
            // TODO(testing): This panic can occur if wallet is in invalid state.
            // Consider returning Result<&TariAddress, WalletError> instead.
            // See TESTING_ISSUES.md for full analysis.
            panic!("Internal wallet must have a Tari Address defined!")
        }
    }

    pub async fn tari_wallet_details() -> Option<TariWalletDetails> {
        let internal_wallet_guard = InternalWallet::current().ok()?.read().await;
        internal_wallet_guard.tari_wallet_details.clone()
    }
    // **

    pub async fn import_tari_seed_words(
        seed_words: Vec<String>,
        app_handle: &AppHandle,
    ) -> Result<(WalletId, Vec<u8>), anyhow::Error> {
        let tari_cipher_seed = mnemonic_to_tari_cipher_seed(seed_words).await?;
        let pin_password = PinManager::get_validated_pin_if_defined(app_handle, None).await?;

        let (tari_wallet_details, tari_seed_binary) =
            InternalWallet::add_tari_wallet(app_handle, tari_cipher_seed, pin_password).await?;

        InternalWallet::initialize_with_seed(app_handle).await?;

        Ok((tari_wallet_details.id, tari_seed_binary))
    }

    // Internal method
    //
    // Support only one wallet fow now
    // * Define if we want to have one PIN for all wallets
    async fn add_tari_wallet(
        app_handle: &AppHandle,
        tari_seed: CipherSeed, // decrypted seed
        pin_password_provided: Option<SafePassword>,
    ) -> Result<(TariWalletDetails, Vec<u8>), anyhow::Error> {
        let wallet_id = rand_utils::get_rand_string(6);
        log::info!(target: LOG_TARGET_APP_LOGIC, "Adding Tari Wallet with id: {wallet_id}");

        let encrypted_seed = if PinManager::pin_locked().await {
            let pin_password = match pin_password_provided {
                Some(p) => p,
                None => PinManager::get_validated_pin(app_handle, None).await?,
            };
            tari_seed.encipher(Some(pin_password))?.to_vec()
        } else {
            tari_seed
                .to_binary()
                .expect("[add_tari_wallet] Failed to convert tari seed to binary")
                .to_vec()
        };

        let credentials = Credential {
            encrypted_seed: encrypted_seed.clone(),
        };

        InternalWallet::set_credentials(
            app_handle,
            WalletId::new(wallet_id.clone()),
            &credentials,
            true,
        )
        .await?;

        // We always load the first index
        let wallet_details =
            InternalWallet::get_tari_wallet_details(WalletId::new(wallet_id), tari_seed).await?;
        ConfigWallet::update_field(ConfigWalletContent::add_tari_wallet, wallet_details.clone())
            .await?;

        // Modify the instance directly due to circular usage in initialze_seed
        if INSTANCE.get().is_some() {
            let mut internal_wallet_guard = InternalWallet::current()?.write().await;
            internal_wallet_guard.external_tari_address = None;
            internal_wallet_guard.tari_wallet_details = Some(wallet_details.clone());
            internal_wallet_guard.encrypted_tari_seed = Hidden::hide(Some(encrypted_seed.clone()));
        }
        Ok((wallet_details, encrypted_seed))
    }

    fn remove_tari_wallet(wallet_id: WalletId) -> Result<(), anyhow::Error> {
        log::info!(target: LOG_TARGET_APP_LOGIC, "Removing Tari Wallet with id: {wallet_id:?}");
        let cm = CredentialManager::new_default(wallet_id);
        cm.delete_credential()?;

        Ok(())
    }

    async fn add_monero_wallet(monero_seed: MoneroSeed) -> Result<Vec<u8>, anyhow::Error> {
        log::info!(target: LOG_TARGET_APP_LOGIC, "Adding new Monero Wallet");
        let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
        // A generated seed must never overwrite the Monero credential already in the keyring.
        if monero_credential_exists().await {
            return Err(monero_keys_found_problem());
        }
        InternalWallet::store_monero_seed(monero_seed).await
    }

    /// Writes the seed under the `monero` keyring entry, replacing whatever is there, and
    /// records its address as generated. The caller holds `MONERO_CREDENTIAL_LOCK`; only
    /// `add_monero_wallet`, after its guard, and the user's start fresh may call this.
    async fn store_monero_seed(monero_seed: MoneroSeed) -> Result<Vec<u8>, anyhow::Error> {
        let cm = CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()));
        let monero_seed_binary = (*monero_seed.inner())
            .to_binary()
            .expect("Failed to convert monero seed to binary");

        let credentials = Credential {
            encrypted_seed: monero_seed_binary.clone(),
        };
        cm.set_credentials(&credentials).await?;

        let monero_address = monero_seed
            .to_address::<Mainnet>()
            .unwrap_or(DEFAULT_MONERO_ADDRESS.to_string());
        ConfigWallet::update_field(
            ConfigWalletContent::set_generated_monero_address,
            monero_address,
        )
        .await?;

        Ok(monero_seed_binary)
    }

    fn remove_monero_wallet() -> Result<(), anyhow::Error> {
        log::info!(target: LOG_TARGET_APP_LOGIC, "Removing Monero Wallet");
        let cm = CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()));
        cm.delete_credential()?;

        Ok(())
    }

    /// Returns the new PIN, which the L2 store is moved onto next.
    pub async fn recover_forgotten_pin(
        app_handle: &AppHandle,
        tari_seed: CipherSeed,
        owned_wallet: &TariWalletDetails,
        monero_address_is_generated: bool,
        monero_seed: Option<MoneroSeed>,
    ) -> Result<SafePassword, anyhow::Error> {
        // The wallet and the Monero flag are captured by the caller before this dialog; nothing
        // read after it may decide which credentials are rewritten.
        let (prompt_id, pin_password) = PinManager::create_pin(app_handle).await?;
        let result = InternalWallet::recover_seeds_with_pin(
            app_handle,
            tari_seed,
            owned_wallet,
            monero_address_is_generated,
            monero_seed,
            &pin_password,
        )
        .await;
        report_created_pin(prompt_id, &result).await;
        result.map(|()| pin_password)
    }

    /// Re-enciphers the seeds of a wallet whose PIN was forgotten with the new PIN.
    async fn recover_seeds_with_pin(
        app_handle: &AppHandle,
        tari_seed: CipherSeed,
        owned_wallet: &TariWalletDetails,
        monero_address_is_generated: bool,
        monero_seed: Option<MoneroSeed>,
        pin_password: &SafePassword,
    ) -> Result<(), anyhow::Error> {
        let encrypted_monero_seed = if monero_address_is_generated {
            let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
            // The old Monero blob is enciphered with the forgotten PIN, so it is replaced here:
            // either with the seed the caller proved derives the recorded address, or, when the
            // user asked for that, with a new Monero wallet.
            let (monero_seed, new_monero_address) = match monero_seed {
                Some(monero_seed) => (monero_seed, None),
                None => {
                    let monero_seed = generate_monero_seed()?;
                    let monero_address = monero_seed
                        .to_address::<Mainnet>()
                        .unwrap_or(DEFAULT_MONERO_ADDRESS.to_string());
                    (monero_seed, Some(monero_address))
                }
            };
            let encrypted_monero_seed = cryptography::encrypt(monero_seed.inner(), pin_password)?;
            InternalWallet::set_credentials(
                app_handle,
                WalletId::new(MONERO_WALLET_ID.to_string()),
                &Credential {
                    encrypted_seed: encrypted_monero_seed.clone(),
                },
                false,
            )
            .await?;
            if let Some(monero_address) = new_monero_address {
                log::info!(target: LOG_TARGET_APP_LOGIC, "New Monero wallet created during PIN recovery");
                ConfigWallet::update_field(
                    ConfigWalletContent::set_generated_monero_address,
                    monero_address,
                )
                .await?;
            }
            Some(encrypted_monero_seed)
        } else {
            None // External Monero address, no seed to recover
        };
        let encrypted_tari_seed = {
            // Encrypt Tari Seed with PIN
            let encrypted_tari_seed = tari_seed.encipher(Some(pin_password.clone()))?.to_vec();
            InternalWallet::set_credentials(
                app_handle,
                owned_wallet.id.clone(),
                &Credential {
                    encrypted_seed: encrypted_tari_seed.clone(),
                },
                false,
            )
            .await?;
            encrypted_tari_seed
        };
        PinManager::set_pin_locked().await?;

        if InternalWallet::is_initialized() {
            let mut internal_wallet_guard = InternalWallet::current()?.write().await;
            internal_wallet_guard.encrypted_monero_seed = Hidden::hide(encrypted_monero_seed);
            // The new blob belongs to the owned wallet; never attach it to a different one.
            if internal_wallet_guard
                .tari_wallet_details
                .as_ref()
                .is_some_and(|details| details.id == owned_wallet.id)
            {
                internal_wallet_guard.encrypted_tari_seed = Hidden::hide(Some(encrypted_tari_seed));
            }
        }

        Ok(())
    }

    /// Restore the unpinned seeds after a partial PIN setup failure.
    async fn restore_plain_pin_credentials(
        app_handle: &AppHandle,
        wallet_id: WalletId,
        tari_seed: &[u8],
        monero_seed: Option<&[u8]>,
    ) -> Result<(), anyhow::Error> {
        let tari_result = InternalWallet::set_credentials(
            app_handle,
            wallet_id,
            &Credential {
                encrypted_seed: tari_seed.to_vec(),
            },
            false,
        )
        .await;
        let monero_result = if let Some(monero_seed) = monero_seed {
            InternalWallet::set_credentials(
                app_handle,
                WalletId::new(MONERO_WALLET_ID.to_string()),
                &Credential {
                    encrypted_seed: monero_seed.to_vec(),
                },
                false,
            )
            .await
        } else {
            Ok(())
        };
        tari_result?;
        monero_result
    }

    /// Asks for a new PIN, enciphers the stored seeds with it and returns it.
    pub async fn create_pin(app_handle: &AppHandle) -> Result<SafePassword, anyhow::Error> {
        if PinManager::pin_locked().await {
            // The stored seeds are already enciphered with a PIN and nothing decrypts twice.
            return Err(anyhow!("A PIN is already set for this wallet"));
        }
        let (prompt_id, pin_password) = PinManager::create_pin(app_handle).await?;
        let result = InternalWallet::encipher_seeds_with_pin(app_handle, &pin_password).await;
        report_created_pin(prompt_id, &result).await;
        result.map(|()| pin_password)
    }

    /// Enciphers the stored plain seeds with a new PIN and marks the wallet PIN locked.
    async fn encipher_seeds_with_pin(
        app_handle: &AppHandle,
        pin_password: &SafePassword,
    ) -> Result<(), anyhow::Error> {
        // Read the Tari seed before any credential is rewritten, so a wallet whose Tari seed is
        // unreadable keeps its Monero seed as it is.
        let tari_seed = InternalWallet::get_tari_seed(None).await?;
        let wallet_id = InternalWallet::tari_wallet_details()
            .await
            .ok_or_else(|| anyhow!("Seedless Wallet does not support PIN enciphering"))?
            .id;
        let plain_tari_seed = Zeroizing::new(
            tari_seed
                .to_binary()
                .map_err(|e| anyhow!("Failed to encode the Tari seed: {e:?}"))?
                .to_vec(),
        );
        let encrypted_tari_seed = tari_seed.encipher(Some(pin_password.clone()))?.to_vec();

        let monero_generated = *ConfigWallet::content().await.monero_address_is_generated();
        let _monero_credential = if monero_generated {
            Some(MONERO_CREDENTIAL_LOCK.lock().await)
        } else {
            None
        };
        let mut plain_monero_seed = None;
        let encrypted_monero_seed = if monero_generated {
            // Encrypt Monero Seed with PIN. An earlier run can have written this credential and
            // then failed, so a blob that already decrypts with this PIN is kept as it is:
            // encrypting it again would bury the seed.
            let stored_monero_seed = InternalWallet::get_credentials(
                app_handle,
                WalletId::new(MONERO_WALLET_ID.to_string()),
                false,
            )
            .await?
            .encrypted_seed;
            let encrypted_monero_seed =
                if let Ok(plain) = cryptography::decrypt(&stored_monero_seed, pin_password) {
                    plain_monero_seed = Some(plain);
                    stored_monero_seed
                } else if stored_monero_seed.len() == 32 {
                    // A plain Monero seed, as written before any PIN existed.
                    plain_monero_seed = Some(Zeroizing::new(stored_monero_seed.clone()));
                    let encrypted_monero_seed =
                        cryptography::encrypt(&stored_monero_seed, pin_password)?;
                    // Do not hold MONERO_CREDENTIAL_LOCK across a keyring dialog. If the Tari
                    // write below fails, restore this plain seed before releasing the lock.
                    InternalWallet::set_credentials(
                        app_handle,
                        WalletId::new(MONERO_WALLET_ID.to_string()),
                        &Credential {
                            encrypted_seed: encrypted_monero_seed.clone(),
                        },
                        false,
                    )
                    .await?;
                    encrypted_monero_seed
                } else {
                    return Err(anyhow!(
                        "Stored Monero seed is neither plain nor enciphered with this PIN"
                    ));
                };
            Some(encrypted_monero_seed)
        } else {
            // External Monero address is used, no seed to encrypt
            None
        };
        // Both failure paths below put the pre-PIN seeds back. The Tari write runs under the
        // Monero lock taken above; the PIN-state rollback takes it again after the drop.
        let restore = || {
            InternalWallet::restore_plain_pin_credentials(
                app_handle,
                wallet_id.clone(),
                &plain_tari_seed,
                plain_monero_seed.as_deref().map(Vec::as_slice),
            )
        };
        if let Err(tari_error) = InternalWallet::set_credentials(
            app_handle,
            wallet_id.clone(),
            &Credential {
                encrypted_seed: encrypted_tari_seed.clone(),
            },
            false,
        )
        .await
        {
            restore().await.map_err(|rollback_error| {
                anyhow!("Tari credential write failed: {tari_error}; credential rollback failed: {rollback_error}")
            })?;
            return Err(tari_error);
        }
        drop(_monero_credential);
        PinManager::set_pin_locked_with_rollback(|| async {
            let _rollback_guard = if monero_generated {
                Some(MONERO_CREDENTIAL_LOCK.lock().await)
            } else {
                None
            };
            restore().await
        })
        .await?;

        if InternalWallet::is_initialized() {
            let mut internal_wallet_guard = InternalWallet::current()?.write().await;
            internal_wallet_guard.encrypted_monero_seed = Hidden::hide(encrypted_monero_seed);
            internal_wallet_guard.encrypted_tari_seed =
                Hidden::hide(Some(encrypted_tari_seed.clone()));
        }

        Ok(())
    }

    async fn get_credentials(
        app_handle: &AppHandle,
        id: WalletId,
        forced: bool,
    ) -> Result<Credential, anyhow::Error> {
        let cm = CredentialManager::new_default(id);
        let seed = if forced {
            // Infinitely retry until the user proceeds with keyring
            retry_with_keyring_dialog(
                app_handle,
                || cm.get_credentials(),
                "Failed to get credentials",
            )
            .await?
            .encrypted_seed
        } else {
            // No retries
            cm.get_credentials().await?.encrypted_seed
        };
        Ok(Credential {
            encrypted_seed: seed,
        })
    }

    async fn set_credentials(
        app_handle: &AppHandle,
        id: WalletId,
        credential: &Credential,
        forced: bool,
    ) -> Result<(), anyhow::Error> {
        let cm = CredentialManager::new_default(id);
        if forced {
            // Infinitely retry until the user proceed with keyring
            retry_with_keyring_dialog(
                app_handle,
                || cm.set_credentials(credential),
                "Failed to set credentials",
            )
            .await?;
        } else {
            // No retries
            cm.set_credentials(credential).await?;
        }
        Ok(())
    }

    /// Reads the Tari credential once at startup so a lost or unreadable keyring entry is
    /// reported now instead of at the user's first spend. Never forced, and the only keyring
    /// read on any startup path: callers that just want the check drop the credential.
    async fn probe_tari_credential(wallet_id: WalletId) -> Result<Credential, anyhow::Error> {
        match CredentialManager::new_default(wallet_id)
            .get_credentials()
            .await
        {
            Ok(credential) => Ok(credential),
            Err(e) => {
                let kind = credential_error_tag(&e);
                log::error!(target: LOG_TARGET_APP_LOGIC, "[probe_tari_credential] Tari seed credential is unreadable: {kind}");
                sentry::with_scope(
                    |scope| scope.set_tag("wallet.seed_probe", kind),
                    || {
                        sentry::capture_message(
                            "Tari seed credential unreadable at startup",
                            sentry::Level::Error,
                        )
                    },
                );
                Err(wallet_keys_problem(kind))
            }
        }
    }

    async fn load_latest_version(
        app_handle: &AppHandle,
        wallet_config: ConfigWalletContent,
    ) -> Result<InternalWallet, anyhow::Error> {
        log::info!(target: LOG_TARGET_APP_LOGIC, "Internal Wallet latest version detected.");
        // An inconsistent wallet config is reported, not fatal: the error reaches the critical
        // problem dialog instead of killing every launch.
        if (*wallet_config.tari_wallets()).is_empty() {
            return Err(wallet_settings_problem(
                "wallet-config-incomplete",
                "tari_wallets",
            ));
        }
        // The Monero address is optional: only solo CPU mining needs it, and refuses without it.
        let monero_address =
            restore_blank_monero_address(wallet_config.monero_address().clone()).await?;

        let (encrypted_tari_seed, tari_wallet_details) = {
            match ConfigWallet::content().await.tari_wallet_details() {
                Some(wallet_details) => {
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Extracted(wallet config file) Tari Wallet Details: {wallet_details:?}");
                    (None, wallet_details.clone())
                }
                _ => {
                    // If wallet details are not saved in the config file, extract them from the decrypted seed.
                    let tari_wallet_id =
                        (*wallet_config.tari_wallets()).first().ok_or_else(|| {
                            anyhow!("Selected wallet not found in the wallet config!")
                        })?;
                    let encrypted_tari_seed = match InternalWallet::get_credentials(
                        app_handle,
                        tari_wallet_id.clone(),
                        true,
                    )
                    .await
                    {
                        Ok(cred) => cred.encrypted_seed,
                        Err(e) => return Err(anyhow!("Failed to get credentials: {e}")),
                    };
                    let tari_cipher_seed = if PinManager::pin_locked().await {
                        let pin_password = PinManager::get_validated_pin(app_handle, None).await?;
                        match CipherSeed::from_enciphered_bytes(
                            &encrypted_tari_seed,
                            Some(pin_password),
                        ) {
                            Ok(seed) => seed,
                            Err(_) => {
                                return Err(anyhow!("Wrong PIN entered!"));
                            }
                        }
                    } else {
                        // Seed not yet encrypted with PIN
                        decode_plain_seed(&encrypted_tari_seed)?
                    };
                    let wallet_details = InternalWallet::get_tari_wallet_details(
                        tari_wallet_id.clone(),
                        tari_cipher_seed,
                    )
                    .await?;
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Extracted(seed from credentials) Tari Wallet Details: {wallet_details:?}");
                    (Some(encrypted_tari_seed), wallet_details)
                }
            }
        };

        Ok(InternalWallet {
            tari_address_type: TariAddressType::Internal,
            encrypted_tari_seed: Hidden::hide(encrypted_tari_seed),
            encrypted_monero_seed: Hidden::hide(None), // Prompt when needed
            monero_address,
            external_tari_address: None,
            tari_wallet_details: Some(tari_wallet_details),
        })
    }

    async fn get_legacy_credentials_forced(
        app_handle: &AppHandle,
        app_config_dir: &Path,
    ) -> Result<LegacyCredential, anyhow::Error> {
        let legacy_cm = LegacyCredentialManager::new_default(app_config_dir.to_path_buf());
        let legacy_credential = retry_with_keyring_dialog(
            app_handle,
            || legacy_cm.get_credentials(),
            "Failed to get credentials",
        )
        .await?;
        Ok(legacy_credential)
    }

    async fn migrate(
        app_handle: &AppHandle,
        app_config_dir: &Path,
        old_wallet_config: LegacyWalletConfig,
    ) -> Result<(TariWalletDetails, Vec<u8>, Option<Vec<u8>>), anyhow::Error> {
        // `LegacyCredentialManager` already picks between the keyring and the fallback file, and
        // the legacy config file carries a passphrase of its own, so a credential that cannot be
        // read is not fatal here.
        let legacy_cred: Option<LegacyCredential> =
            match InternalWallet::get_legacy_credentials_forced(app_handle, app_config_dir).await {
                Ok(cred) => Some(cred),
                Err(e) => {
                    log::warn!(target: LOG_TARGET_APP_LOGIC, "Legacy credential not readable, falling back to the legacy config file: {e}");
                    None
                }
            };

        // Migrate Monero Seed if exists in the LegacyCredential
        let monero_seed_binary = legacy_cred
            .as_ref()
            .and_then(|cred| cred.monero_seed)
            .map(|seed| seed.to_vec());
        if let Some(ref monero_seed) = monero_seed_binary {
            let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
            let credentials = Credential {
                encrypted_seed: monero_seed.clone(),
            };
            InternalWallet::set_credentials(
                app_handle,
                WalletId::new(MONERO_WALLET_ID.to_string()),
                &credentials,
                true,
            )
            .await?;
        } else {
            log::info!(target: LOG_TARGET_APP_LOGIC, "Monero Seed not found for migration");
        }

        // Migrate Tari Seed
        let tari_seed_enciphered_bytes =
            Vec::<u8>::from_monero_base58(&old_wallet_config.seed_words_encrypted_base58)
                .map_err(|e| anyhow!(e.to_string()))?;
        // Try every passphrase still on this machine: the credential's, then the one pre-v0.8
        // versions wrote into the legacy config file, then none at all.
        let tari_seed = decrypt_legacy_tari_seed(
            &tari_seed_enciphered_bytes,
            [
                legacy_cred.and_then(|cred| cred.tari_seed_passphrase),
                old_wallet_config.passphrase,
                None,
            ],
        )?;
        let (tari_wallet_details, tari_seed_binary) =
            InternalWallet::add_tari_wallet(app_handle, tari_seed, None).await?;

        Ok((tari_wallet_details, tari_seed_binary, monero_seed_binary))
    }

    /// Removes the plaintext legacy credential files left behind after a successful migration to
    /// the keyring-backed store. Runs on every launch and is a no-op when nothing is left to
    /// clean, so only users who still have the legacy files ever reach the keyring reads below.
    /// Those reads are forced: on macOS that shows the app's standard keychain dialog at the
    /// moment of need instead of silently deferring forever on a locked keychain. A missing
    /// entry is not retried and simply defers the cleanup to a later launch.
    ///
    /// It must be called from a path common to all wallet modes (standard, seedless and exchange),
    /// because a user can switch modes after migrating and would otherwise keep these files
    /// forever; when the config lists no Tari wallet it exits before touching the keyring.
    /// It also requires the global wallet instance to be initialised, as a second line of defence
    /// for callers that reach this point after a failed or half-completed wallet setup.
    ///
    /// Only the current network directory is handled, because the keyring entries used as the
    /// safety gate are network-specific. Other networks are cleaned when the app runs on them.
    pub async fn purge_legacy_credential_files(app_handle: &AppHandle) {
        let app_config_dir = match app_handle.path().app_config_dir() {
            Ok(dir) => dir,
            Err(e) => {
                log::warn!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup skipped, no app config dir: {e}");
                return;
            }
        };
        let legacy_dir = app_config_dir.join(Network::get_current().as_key_str());
        let fallback_file = legacy_dir.join(LEGACY_FALLBACK_FILE_NAME);
        let legacy_wallet_config = legacy_dir.join(LEGACY_WALLET_CONFIG_FILE_NAME);

        if !fallback_file.exists() && !legacy_wallet_config.exists() {
            return;
        }

        if !InternalWallet::is_initialized() {
            log::info!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup deferred, wallet not initialised");
            return;
        }

        // Safety gate: never delete the only remaining copy of a seed. The current config must be
        // at exactly the schema version this code understands and every configured Tari wallet
        // must be readable from the keyring right now: new wallets are prepended to the list, so
        // the migrated wallet is not necessarily the first entry.
        let wallet_config = ConfigWallet::content().await;
        if *wallet_config.version_counter() != WALLET_VERSION {
            return;
        }
        if wallet_config.tari_wallets().is_empty() {
            return;
        }
        for wallet_id in wallet_config.tari_wallets() {
            if let Err(e) =
                InternalWallet::get_credentials(app_handle, wallet_id.clone(), true).await
            {
                let id = wallet_id.as_str();
                log::info!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup deferred, Tari keyring entry for wallet {id} not readable: {e}");
                return;
            }
        }

        // The legacy config holds the only copy of the legacy wallet's seed, so it is removed only
        // when the wallet in use is that same wallet. After a silent replacement the addresses
        // differ and both files stay: the fallback file holds the passphrase that decrypts it.
        if legacy_wallet_config.exists() {
            let legacy_address = std::fs::read_to_string(&legacy_wallet_config)
                .ok()
                .and_then(|raw| serde_json::from_str::<LegacyWalletConfig>(&raw).ok())
                .map(|legacy| legacy.tari_address_base58);
            let keep_reason = match legacy_address {
                Some(address) => legacy_config_keep_reason(
                    &address,
                    wallet_config.tari_wallets().first(),
                    wallet_config.tari_wallet_details().as_ref(),
                ),
                None => Some("legacy_config_unreadable"),
            };
            if let Some(reason) = keep_reason {
                log::info!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup deferred, reason={reason}");
                return;
            }
        }

        // If the legacy file carried a Monero seed, the migrated Monero entry must be readable too.
        // The gate fails closed: an unreadable or undecodable file may still hold the only copy of
        // the Monero seed, so only a genuinely empty file skips the keyring check.
        if fallback_file.exists() {
            let bytes = match std::fs::read(&fallback_file) {
                Ok(bytes) => bytes,
                Err(e) => {
                    log::warn!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup deferred, cannot read {fallback_file:?}: {e}");
                    return;
                }
            };
            if !bytes.is_empty() {
                let legacy_credential = match serde_cbor::from_slice::<LegacyCredential>(&bytes) {
                    Ok(credential) => credential,
                    Err(e) => {
                        log::warn!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup deferred, cannot parse legacy credential file {fallback_file:?}: {e}");
                        return;
                    }
                };
                if legacy_credential.monero_seed.is_some()
                    && let Err(e) = InternalWallet::get_credentials(
                        app_handle,
                        WalletId::new(MONERO_WALLET_ID.to_string()),
                        true,
                    )
                    .await
                {
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Legacy credential cleanup deferred, Monero keyring entry not readable: {e}");
                    return;
                }
            }
        }

        for path in [fallback_file, legacy_wallet_config] {
            match wipe_and_remove_file(&path) {
                Ok(true) => {
                    log::info!(target: LOG_TARGET_APP_LOGIC, "Removed legacy credential file {path:?}");
                }
                Ok(false) => {}
                Err(e) => {
                    log::warn!(target: LOG_TARGET_APP_LOGIC, "Could not remove legacy credential file {path:?}: {e}");
                }
            }
        }
    }

    /// Build the wallet-side key manager used to sign minotari transactions.
    ///
    /// When a PIN is configured this prompts for it (with `pin_context` shown in the
    /// dialog); this is the PIN gate for outgoing transactions.
    pub async fn get_key_manager(
        app_handle: &AppHandle,
        pin_context: Option<PinPromptContext>,
    ) -> Result<KeyManager, anyhow::Error> {
        let signing_wallet = Self::get_signing_wallet(app_handle, pin_context).await?;
        KeyManager::new(signing_wallet).map_err(|e| anyhow!(e.to_string()))
    }

    /// The full (spend-capable) wallet rebuilt from the stored seed, raising the PIN
    /// prompt when a PIN is configured. This is the one place the seed leaves the
    /// keychain for signing; every spend path goes through here.
    pub async fn get_signing_wallet(
        app_handle: &AppHandle,
        pin_context: Option<PinPromptContext>,
    ) -> Result<WalletType, anyhow::Error> {
        let tari_wallet_details = Self::tari_wallet_details().await;

        if tari_wallet_details.is_some() {
            let tari_cipher_seed = Self::get_tari_seed_with_prompt(app_handle, pin_context).await?;
            let seed_words_wallet = SeedWordsWallet::construct_new(tari_cipher_seed)
                .map_err(|e| anyhow!(e.to_string()))?;

            Ok(WalletType::SeedWords(seed_words_wallet))
        } else {
            Err(anyhow!(
                "Seedless Wallet does not support Key Manager extraction"
            ))
        }
    }

    pub async fn get_tari_wallet_details(
        wallet_id: WalletId,
        tari_cipher_seed: CipherSeed,
    ) -> Result<TariWalletDetails, anyhow::Error> {
        let wallet_birthday = tari_cipher_seed.birthday();

        let seed_words_wallet = SeedWordsWallet::construct_new(tari_cipher_seed.clone())
            .map_err(|e| anyhow!(e.to_string()))?;

        let tx_key_manager = KeyManager::new(WalletType::SeedWords(seed_words_wallet))
            .map_err(|e| anyhow!(e.to_string()))?;
        let view_key = tx_key_manager.get_view_key();
        let view_key_private = tx_key_manager
            .get_private_key(&view_key.key_id)
            .map_err(|e| anyhow!(e.to_string()))?;
        let view_key_public = view_key.pub_key;
        let spend_key = tx_key_manager.get_spend_key().pub_key;

        let network = Network::get_current_or_user_setting_or_default();
        let tari_address = TariAddress::new_dual_address(
            view_key_public.clone(),
            spend_key.clone(),
            network,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .map_err(|e| anyhow!(e.to_string()))?;

        Ok(TariWalletDetails {
            id: wallet_id,
            tari_address,
            wallet_birthday,
            spend_public_key_hex: spend_key.to_hex(),
            view_private_key_hex: ViewPrivateKeyHex::new(view_key_private.to_hex()),
        })
    }

    /** Method safe to use before init - fallbacks to the credential manager */
    pub async fn get_tari_seed(
        pin_password: Option<SafePassword>,
    ) -> Result<CipherSeed, anyhow::Error> {
        let encrypted_tari_seed = {
            let state_result = if InternalWallet::is_initialized() {
                let internal_wallet = InternalWallet::current()?.read().await;
                internal_wallet.encrypted_tari_seed.reveal().clone()
            } else {
                None
            };

            // Try to get from state
            if let Some(encrypted_tari_seed) = state_result {
                encrypted_tari_seed
            }
            // Try to get from credentials
            else {
                let wallets = ConfigWallet::content().await.tari_wallets().clone();
                if let Some(wallet_id) = wallets.first() {
                    let result = CredentialManager::new_default(wallet_id.clone())
                        .get_credentials()
                        .await;

                    match result {
                        Ok(cred) => {
                            // Update store if not yet set to store
                            if InternalWallet::is_initialized() {
                                let mut internal_wallet_guard =
                                    InternalWallet::current()?.write().await;
                                internal_wallet_guard.encrypted_tari_seed =
                                    Hidden::hide(Some(cred.encrypted_seed.clone()));
                            }
                            cred.encrypted_seed
                        }
                        Err(e) => {
                            log::error!(target: LOG_TARGET_APP_LOGIC, "[get_tari_seed] Failed to read the Tari seed from the keyring: {}", credential_error_tag(&e));
                            // Only display once
                            #[cfg(target_os = "macos")]
                            EventsEmitter::emit_show_keyring_dialog().await;

                            return Err(anyhow!("Failed to get tari seed from keyring: {e}"));
                        }
                    }
                } else {
                    handle_critical_problem("Can't access seed", "[get_tari_seed]", None).await;
                    return Err(anyhow!("Can't access Tari seed"));
                }
            }
        };

        // `from_binary` is unauthenticated: PIN-enciphered bytes decode into a valid-looking seed
        // for a different address. Decode the way the PIN state implies, then the other way, and
        // hand back only a seed that derives the recorded address.
        let recorded = ConfigWallet::content().await.tari_wallet_details().clone();
        let pin_provided = pin_password.is_some();
        let primary = if pin_provided {
            CipherSeed::from_enciphered_bytes(&encrypted_tari_seed, pin_password).ok()
        } else {
            decode_plain_seed(&encrypted_tari_seed).ok()
        };
        if let Some(seed) = primary
            && seed_proves_recorded_address(&seed, recorded.as_ref()).await != Some(false)
        {
            return Ok(seed);
        }

        // The stored bytes can be in the other form than the PIN state says. That decode is only
        // trusted when the recorded address proves it, so a wrong seed is never returned.
        let secondary = if pin_provided {
            decode_plain_seed(&encrypted_tari_seed).ok()
        } else {
            CipherSeed::from_enciphered_bytes(&encrypted_tari_seed, None).ok()
        };
        if let Some(seed) = secondary
            && seed_proves_recorded_address(&seed, recorded.as_ref()).await == Some(true)
        {
            return Ok(seed);
        }

        if pin_provided {
            Err(anyhow!("Wrong PIN entered!"))
        } else {
            log::error!(target: LOG_TARGET_APP_LOGIC, "[get_tari_seed] No Tari seed decode derives the recorded wallet address.");
            // The plain decode failed the proof, so the stored blob is enciphered even though the
            // config says no PIN is set. Callers can recover by asking for one.
            Err(SeedNeedsPin.into())
        }
    }

    /// Reads the Tari seed, asking for a PIN when the stored blob turns out to be PIN-protected
    /// while the config says no PIN is set.
    pub async fn get_tari_seed_with_prompt(
        app_handle: &AppHandle,
        context: Option<PinPromptContext>,
    ) -> Result<CipherSeed, anyhow::Error> {
        let pin_password = PinManager::get_validated_pin_if_defined(app_handle, context).await?;
        let pin_given = pin_password.is_some();
        match InternalWallet::get_tari_seed(pin_password).await {
            Err(e) if !pin_given && e.downcast_ref::<SeedNeedsPin>().is_some() => {
                // The prompt's own validation decrypts the stored blob rather than trusting the
                // config flag, so it still works while `pin_locked` is false.
                let pin_password =
                    PinManager::get_validated_pin(app_handle, Some(PinPromptContext::SeedNeedsPin))
                        .await
                        .map_err(|_| anyhow!(SEED_PIN_REQUIRED))?;
                InternalWallet::get_tari_seed(Some(pin_password)).await
            }
            result => result,
        }
    }

    /// Re-enciphers a Monero seed still on the legacy SHA-256 PIN key (GHSA-gr4c-r43w-8pp9)
    /// under the current Argon2id one. Only call with a PIN that has just been validated.
    ///
    /// Reads the keyring, never the in-memory copy: a recovery that failed half-way can leave
    /// the cache holding the old seed, and writing that back would bury the replacement.
    /// Runs whatever the payout address: switching to an external address keeps the old
    /// credential, which would otherwise stay a cheap way to guess the shared PIN.
    pub async fn upgrade_monero_seed_cipher(
        pin_password: &SafePassword,
    ) -> Result<(), anyhow::Error> {
        if MONERO_CIPHER_CURRENT.load(Ordering::Acquire) {
            return Ok(());
        }
        let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
        let cm = CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()));
        let stored = match cm.get_credentials().await {
            Ok(credential) => credential.encrypted_seed,
            Err(CredentialError::NoEntry(_)) => {
                MONERO_CIPHER_CURRENT.store(true, Ordering::Release);
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        match cryptography::upgrade(&stored, pin_password)? {
            Some(upgraded) => {
                cm.set_credentials(&Credential {
                    encrypted_seed: upgraded.clone(),
                })
                .await?;
                if InternalWallet::is_initialized() {
                    InternalWallet::current()?
                        .write()
                        .await
                        .encrypted_monero_seed = Hidden::hide(Some(upgraded));
                }
                log::info!(target: LOG_TARGET_APP_LOGIC, "Monero seed moved to the Argon2id PIN cipher");
            }
            // A legacy blob this PIN can't open (the Tari and Monero credentials were restored
            // with different PINs): leave the flag clear so a later PIN entry retries.
            None if cryptography::is_legacy_seed_blob(&stored) => {
                log::warn!(target: LOG_TARGET_APP_LOGIC, "Monero seed is on the legacy PIN cipher but this PIN doesn't open it; will retry on the next PIN entry");
                return Ok(());
            }
            None => {}
        }
        // Every writer now produces plain or current blobs, so one check per session is enough.
        MONERO_CIPHER_CURRENT.store(true, Ordering::Release);
        Ok(())
    }

    /// Asks for the PIN once per launch while the stored Monero seed is still on the legacy
    /// cipher, so users who never otherwise enter their PIN (mining only) still get the
    /// upgrade. Validating the PIN runs `upgrade_monero_seed_cipher`. Cancelling is fine: the
    /// next PIN entry, or the next launch, tries again.
    pub async fn ask_for_monero_seed_cipher_upgrade(app_handle: &AppHandle) {
        if MONERO_CIPHER_CURRENT.load(Ordering::Acquire) || !PinManager::pin_locked().await {
            return;
        }
        let stored =
            match CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()))
                .get_credentials()
                .await
            {
                Ok(credential) => credential.encrypted_seed,
                // Missing or unreadable: nothing to upgrade here, and other paths report failures.
                Err(_) => return,
            };
        if !cryptography::is_legacy_seed_blob(&stored) {
            MONERO_CIPHER_CURRENT.store(true, Ordering::Release);
            return;
        }
        if let Err(e) =
            PinManager::get_validated_pin(app_handle, Some(PinPromptContext::SecurityUpgrade)).await
        {
            log::info!(target: LOG_TARGET_APP_LOGIC, "Security upgrade PIN prompt not completed: {e}");
        }
    }

    /** Method safe to use before init - fallbacks to the credential manager */
    pub async fn get_monero_seed(
        pin_password: Option<SafePassword>,
    ) -> Result<MoneroSeed, anyhow::Error> {
        if !*ConfigWallet::content().await.monero_address_is_generated() {
            return Err(anyhow!(
                "Can't retrieve seed words from an imported monero address!"
            ));
        }

        let state_result = if InternalWallet::is_initialized() {
            let internal_wallet = InternalWallet::current()?.read().await;
            internal_wallet.encrypted_monero_seed.reveal().clone()
        } else {
            None
        };

        // Try to get the encrypted Monero seed from memory first, otherwise fallback to credentials manager.
        let encrypted_monero_seed = {
            if let Some(monero_seed) = state_result {
                monero_seed
            } else {
                // Fallback to credentials manager. Held across the read and the cache write so a
                // PIN recovery or wallet replacement in between can't leave a stale blob cached.
                let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
                match CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()))
                    .get_credentials()
                    .await
                {
                    Ok(cred) => {
                        // Update store if not yet set
                        if InternalWallet::is_initialized() {
                            let mut internal_wallet_guard =
                                InternalWallet::current()?.write().await;
                            internal_wallet_guard.encrypted_monero_seed =
                                Hidden::hide(Some(cred.encrypted_seed.clone()));
                        }
                        cred.encrypted_seed
                    }
                    Err(e) => {
                        log::error!(target: LOG_TARGET_APP_LOGIC, "[get_monero_seed] Failed to read the Monero seed from the keyring: {}", credential_error_tag(&e));
                        #[cfg(target_os = "macos")]
                        EventsEmitter::emit_show_keyring_dialog().await;

                        return Err(anyhow!("Failed to get monero seed from keyring: {e}"));
                    }
                }
            }
        };

        let pin_given = pin_password.is_some();
        let decrypted_monero_seed = if let Some(pin_password) = pin_password {
            cryptography::decrypt(&encrypted_monero_seed, &pin_password)
                .map_err(|_| anyhow!("Wrong PIN entered!"))
        } else {
            // Seed not yet encrypted with PIN
            Ok(Zeroizing::new(encrypted_monero_seed))
        }?;
        let decrypted_monero_seed_bytes: [u8; 32] =
            match decrypted_monero_seed.as_slice().try_into() {
                Ok(bytes) => bytes,
                // Enciphering changes the length, so a plain read of the wrong length means the blob
                // is PIN-protected even though the config says it is not.
                Err(_) if !pin_given => return Err(SeedNeedsPin.into()),
                Err(_) => return Err(anyhow!("Monero seed is not 32 bytes")),
            };
        Ok(MoneroSeed::new(decrypted_monero_seed_bytes))
    }

    pub async fn set_external_monero_address(monero_address: String) -> Result<(), anyhow::Error> {
        if monero_address.trim().is_empty() {
            return Err(anyhow!("The Monero address cannot be empty"));
        }
        ConfigWallet::update_field(
            ConfigWalletContent::set_user_monero_address,
            monero_address.clone(),
        )
        .await?;

        if INSTANCE.get().is_some() {
            let mut internal_wallet_guard = InternalWallet::current()?.write().await;
            internal_wallet_guard.monero_address = monero_address;
        }

        Ok(())
    }

    pub async fn clear_all_wallets() -> Result<(), anyhow::Error> {
        let wallet_config = ConfigWallet::content().await;
        for wallet_id in wallet_config.tari_wallets() {
            InternalWallet::remove_tari_wallet(wallet_id.clone())?
        }
        let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
        InternalWallet::remove_monero_wallet()?;
        Ok(())
    }
}

// ** Utils **

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[repr(u8)]
pub enum TariAddressType {
    Internal = 0,
    External = 1,
}
impl From<TariAddressType> for u8 {
    fn from(val: TariAddressType) -> Self {
        val as u8
    }
}
impl std::fmt::Display for TariAddressType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TariAddressType::Internal => write!(f, "Internal"),
            TariAddressType::External => write!(f, "External"),
        }
    }
}

/// Enum-like tag for a credential failure, safe to log and to send as a Sentry tag.
/// Carries the kind of failure only, never the error's contents.
pub fn credential_error_tag(error: &CredentialError) -> &'static str {
    match error {
        CredentialError::NoEntry(_) => "missing_entry",
        CredentialError::Keyring(_) => "platform_error",
        CredentialError::Serialization(_) => "decode_error",
        CredentialError::Io(_) => "io_error",
    }
}

/// The stored seed only opens with a PIN, though the config says none is set. Distinguishable so
/// callers can ask for one instead of reporting a parse failure that reads as a lost wallet.
#[derive(Debug)]
pub struct SeedNeedsPin;

impl std::fmt::Display for SeedNeedsPin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The wallet keys are protected by a PIN")
    }
}
impl std::error::Error for SeedNeedsPin {}

/// Shown when the user closes or fails the PIN prompt raised by `get_tari_seed_with_prompt`.
/// Toasts render the raw error string, so this has to read as a whole sentence on its own.
pub const SEED_PIN_REQUIRED: &str = "Your wallet keys are protected by a PIN and nothing has been changed. Enter your PIN to view or use your wallet, or contact support.";

async fn handle_critical_problem(
    title: &str,
    description: &str,
    extracted_wallet_details: Option<&TariWalletDetails>,
) {
    let state_wallet_details = InternalWallet::tari_wallet_details().await;
    let tari_address_type = match InternalWallet::current() {
        Ok(instance) => instance.read().await.tari_address_type.to_string(),
        Err(_) => "uninitialized".to_string(),
    };
    log::error!(
        target: LOG_TARGET_APP_LOGIC,
        "Unexpected {}! {} --- State: {:?} | Extracted from seed: {:?}",
        tari_address_type,
        title,
        state_wallet_details,
        extracted_wallet_details
    );
    EventsEmitter::emit_critical_problem(CriticalProblemPayload {
        title: Some(title.to_string()),
        description: Some(description.to_string()),
        error_message: Some(format!(
            "State: {:?}, Extracted: {:?}",
            state_wallet_details.map(|d| d.tari_address),
            extracted_wallet_details.map(|d| d.tari_address.clone())
        )),
    })
    .await;
}

async fn retry_with_keyring_dialog<F, Fut, T>(
    _app_handle: &AppHandle,
    mut operation: F,
    log_msg: &'static str,
) -> Result<T, anyhow::Error>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, CredentialError>>,
{
    // Skip the keyring dialog for non-macos platforms(only mac os prompts for a keyring)
    #[cfg(not(target_os = "macos"))]
    {
        operation().await.map_err(|e| {
            log::error!(target: LOG_TARGET_APP_LOGIC, "{log_msg}: {e}");
            e.into()
        })
    }

    #[cfg(target_os = "macos")]
    loop {
        match operation().await {
            Ok(result) => return Ok(result),
            Err(CredentialError::Keyring(_)) => {
                use tauri::Listener;
                use tokio::sync::oneshot;
                EventsEmitter::emit_show_keyring_dialog().await;
                let (tx, rx) = oneshot::channel();
                _app_handle.once("keyring-dialog-response", |_event| {
                    let _unused = tx.send(true);
                });
                let _unused = rx.await.unwrap_or_default();
                // Loop will retry
            }
            Err(err) => {
                log::error!(target: LOG_TARGET_APP_LOGIC, "{log_msg}: {err}");
                return Err(err.into());
            }
        }
    }
}

/// Open the legacy enciphered seed with the first passphrase that works. A failure is an error
/// the user can act on: the panic this replaces fired before anything persisted, so the same
/// state crashed every launch.
pub(crate) fn decrypt_legacy_tari_seed(
    enciphered_bytes: &[u8],
    passphrases: impl IntoIterator<Item = Option<SafePassword>>,
) -> Result<CipherSeed, anyhow::Error> {
    passphrases
        .into_iter()
        .find_map(|passphrase| CipherSeed::from_enciphered_bytes(enciphered_bytes, passphrase).ok())
        .ok_or_else(|| anyhow!("Failed to decrypt legacy Tari seed"))
}

/// Reads a seed stored without a PIN. Since tari 6.3 that is the seed enciphered under the
/// default passphrase; before it, it was the bincode of the plain struct, which 6.3 still
/// reads but only in its JSON form.
pub(crate) fn decode_plain_seed(bytes: &[u8]) -> Result<CipherSeed, anyhow::Error> {
    if let Ok(seed) = CipherSeed::from_binary(bytes) {
        return Ok(seed);
    }
    // version (1), birthday (2, little endian), entropy (16), salt (5)
    if bytes.len() != 24 {
        return Err(anyhow!("Could not parse Tari Seed from binary"));
    }
    // Sized up front, so the buffer holding the entropy never reallocates and leaves a copy.
    let mut json = Zeroizing::new(String::with_capacity(160));
    let push_list = |json: &mut String, list: &[u8]| -> std::fmt::Result {
        json.push('[');
        for (i, byte) in list.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            write!(json, "{byte}")?;
        }
        json.push(']');
        Ok(())
    };
    write!(
        json,
        "{{\"version\":{},\"birthday\":{},\"entropy\":",
        bytes[0],
        u16::from_le_bytes([bytes[1], bytes[2]])
    )?;
    push_list(&mut json, &bytes[3..19])?;
    json.push_str(",\"salt\":");
    push_list(&mut json, &bytes[19..24])?;
    json.push('}');
    CipherSeed::from_json(&json).map_err(|e| anyhow!("Could not parse Tari Seed from binary: {e}"))
}

/// Derive the address from a decoded seed and compare it with the recorded one. `None` when
/// nothing is recorded, so there is nothing to prove against.
pub(crate) async fn seed_proves_recorded_address(
    seed: &CipherSeed,
    recorded: Option<&TariWalletDetails>,
) -> Option<bool> {
    let recorded = recorded?;
    Some(
        match InternalWallet::get_tari_wallet_details(recorded.id.clone(), seed.clone()).await {
            Ok(derived) => derived.tari_address == recorded.tari_address,
            Err(_) => false,
        },
    )
}

/// Forgot-PIN ownership check. The forgotten PIN enciphers the owned wallet's seed recorded on
/// disk, so the seed words must derive that wallet's address. A selected external address plays
/// no part. Returns the owned details so recovery writes to the wallet id checked here.
pub(crate) fn owned_wallet_for_pin_recovery(
    derived_address: &TariAddress,
    owned: Option<TariWalletDetails>,
) -> Result<TariWalletDetails, String> {
    let owned =
        owned.ok_or_else(|| "No wallet with seed words is set up on this device".to_string())?;
    if *derived_address != owned.tari_address {
        return Err("Seed words do not match".to_string());
    }
    Ok(owned)
}

pub async fn mnemonic_to_tari_cipher_seed(
    seed_words: Vec<String>,
) -> Result<CipherSeed, anyhow::Error> {
    let hidden_seed_words = seed_words.into_iter().map(Hidden::hide).collect::<Vec<_>>();
    let seed_words_parsed = SeedWords::new(hidden_seed_words);
    // TODO: use pin to encrypt seed words
    CipherSeed::from_mnemonic(&seed_words_parsed, None).map_err(|e| anyhow::anyhow!(e.to_string()))
}

// ** Legacy Wallet Config **

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LegacyWalletConfig {
    tari_address_base58: String,
    view_key_private_hex: String,
    spend_public_key_hex: String,
    seed_words_encrypted_base58: String,
    /// Written by versions that could not reach the keyring, and dropped from this struct in
    /// v1.2.24, which left those seeds undecryptable. `SafePassword` stores it as a byte
    /// sequence, exactly the shape those versions wrote.
    #[serde(default)]
    passphrase: Option<SafePassword>,
    config_path: Option<PathBuf>,
}
/// Reads the pre-keyring wallet config. `Ok(None)` means the file is absent; a file that
/// cannot be read or parsed is an error, never a reason to create a new wallet.
pub async fn get_old_wallet_config(
    config_dir: &Path,
) -> Result<Option<LegacyWalletConfig>, anyhow::Error> {
    let network = Network::get_current_or_user_setting_or_default()
        .to_string()
        .to_lowercase();
    let old_config_file = config_dir
        .join(network)
        .join(LEGACY_WALLET_CONFIG_FILE_NAME);
    if !old_config_file.exists() {
        return Ok(None);
    }
    let old_config_str = fs::read_to_string(old_config_file).await?;
    let old_config: LegacyWalletConfig = serde_json::from_str(&old_config_str)?;
    Ok(Some(old_config))
}

/// True when the keyring already holds a Monero seed. A keyring error is not proof of one:
/// generating a seed would fail on the same keyring anyway.
async fn monero_credential_exists() -> bool {
    CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()))
        .get_credentials()
        .await
        .is_ok()
}

/// The wallet settings file is gone while the keyring still holds a Monero seed from a previous
/// install, so a new wallet is not created without the user's say-so.
pub(crate) fn monero_keys_found_problem() -> anyhow::Error {
    START_FRESH_OFFERED.store(true, Ordering::SeqCst);
    wallet_settings_problem(
        "wallet-config-missing",
        "Monero keys from a previous install were found, config_wallet.json is missing",
    )
}

/// The keyring no longer returns this wallet's keys. Same carrier as the settings failures,
/// its own title: the file on disk is fine, the credential store is not.
fn wallet_keys_problem(detail: &str) -> anyhow::Error {
    anyhow::Error::new(CriticalProblemPayload {
        title: Some("common:wallet-keys-problem".to_string()),
        description: Some("common:wallet-keys-unreadable".to_string()),
        error_message: Some(detail.to_string()),
    })
}

/// A wallet failure the user has to be told about, as the i18n keys the critical problem
/// dialog translates plus one short technical line it prints raw.
fn wallet_settings_problem(description_key: &str, detail: &str) -> anyhow::Error {
    anyhow::Error::new(CriticalProblemPayload {
        title: Some("common:wallet-settings-problem".to_string()),
        description: Some(format!("common:{description_key}")),
        error_message: Some(detail.to_string()),
    })
}

/// The keyring entry the Monero seed lives under. It is shaped like a Tari wallet id, so the
/// corrupt-config scrape must never offer it as one.
pub(crate) const MONERO_WALLET_ID: &str = "monero";

/// Constant Sentry message; the evidence kind travels as a tag.
const PREVIOUS_WALLET_EVIDENT: &str =
    "Refusing to create a new wallet, a previous wallet is evident";

/// Fails when a previous Tari wallet is evident on this machine, so a new one never replaces it
/// and leaves the old seed in the keyring under an id nothing records. The error reaches the
/// critical problem dialog through the caller in `setup_manager`.
fn refuse_if_previous_wallet_evident(app_config_dir: &Path) -> Result<(), anyhow::Error> {
    let config_backup = ConfigWallet::_get_config_path().with_extension("json.backup");
    let legacy_wallet_config = app_config_dir
        .join(Network::get_current().as_key_str())
        .join(LEGACY_WALLET_CONFIG_FILE_NAME);
    let Some(evidence) = previous_wallet_files(&config_backup, &legacy_wallet_config) else {
        return Ok(());
    };

    log::error!(target: LOG_TARGET_APP_LOGIC, "{PREVIOUS_WALLET_EVIDENT}: {evidence}");
    sentry::with_scope(
        |scope| scope.set_tag("previous_wallet_evidence", evidence),
        || sentry::capture_message(PREVIOUS_WALLET_EVIDENT, sentry::Level::Error),
    );
    Err(previous_wallet_problem(&config_backup))
}

/// The dialog describes the config itself: missing or unreadable. The evidence only decided
/// whether to block and travels in the log line and the Sentry tag.
pub(crate) fn previous_wallet_problem(config_backup: &Path) -> anyhow::Error {
    START_FRESH_OFFERED.store(true, Ordering::SeqCst);
    match config_moved_aside(config_backup) {
        Some(moved_aside) => wallet_settings_problem(
            "wallet-config-unreadable",
            &config_backup
                .with_file_name(moved_aside)
                .display()
                .to_string(),
        ),
        None => wallet_settings_problem(
            "wallet-config-missing",
            "config_wallet.json is missing, config_wallet.json.backup is unreadable",
        ),
    }
}

/// Rebuilds the wallet config from the `config_wallet.json.corrupt.<timestamp>` that startup
/// moved aside, when its wallet list survived and the keyring still holds that wallet's seed.
/// `Ok(true)` when the config names the wallet again; the normal load then rebuilds the cached
/// details from the seed. A zeroed file, a seed the keyring no longer has, or a PIN-enciphered
/// seed with nothing to check a PIN against all leave the config as it is, and the caller
/// refuses to create a wallet exactly as before.
async fn restore_wallet_config_from_moved_aside() -> Result<bool, anyhow::Error> {
    let config_path = ConfigWallet::_get_config_path();
    let Some(moved_aside) = config_moved_aside(&config_path) else {
        return Ok(false);
    };
    let raw = std::fs::read(config_path.with_file_name(moved_aside)).unwrap_or_default();
    let (candidates, monero_address, generated) = scrape_wallet_config(&raw);
    if candidates.is_empty() {
        report_moved_aside_recovery("wallet_id_not_in_corrupt_file");
        return Ok(false);
    }
    // The scan can hand back a damaged id or a stray token; the keyring decides which
    // candidate is the wallet, in file order.
    let mut verified = None;
    for wallet_id in candidates {
        if let Ok(credential) = CredentialManager::new_default(wallet_id.clone())
            .get_credentials()
            .await
        {
            verified = Some((wallet_id, credential));
            break;
        }
    }
    let Some((wallet_id, credential)) = verified else {
        report_moved_aside_recovery("wallet_id_in_corrupt_file_but_no_seed");
        return Ok(false);
    };
    let pin_locked = !seed_is_plain(&credential.encrypted_seed);
    if pin_locked && !(generated && monero_address.is_some()) {
        // While the Tari details are being rebuilt a PIN can only be checked against a
        // generated Monero seed; an imported or lost Monero address leaves nothing to check
        // it against.
        report_moved_aside_recovery("wallet_id_in_corrupt_file_but_pin_unverifiable");
        return Ok(false);
    }
    ConfigWallet::update_field(
        |content, (wallet_id, monero_address, generated, pin_locked): (_, Option<String>, bool, bool)| {
            content.set_tari_wallets(vec![wallet_id]);
            // A lost Monero address stays empty: the load tolerates it.
            match monero_address {
                Some(address) if generated => content.set_generated_monero_address(address),
                Some(address) => content.set_user_monero_address(address),
                None => content,
            };
            let mut pin_locker_state = PinLockerState::default();
            pin_locker_state.set_pin_locked(pin_locked);
            content.set_pin_locker_state(pin_locker_state)
        },
        (wallet_id, monero_address, generated, pin_locked),
    )
    .await?;
    report_moved_aside_recovery("wallet_id_recovered_from_corrupt");
    Ok(true)
}

/// Same tag as the refusal, so one Sentry query shows how each moved-aside config ended.
fn report_moved_aside_recovery(outcome: &'static str) {
    log::warn!(target: LOG_TARGET_APP_LOGIC, "[restore_wallet_config_from_moved_aside] {outcome}");
    sentry::with_scope(
        |scope| scope.set_tag("previous_wallet_evidence", outcome),
        || {
            sentry::capture_message(
                "Wallet config recovery from the moved-aside file",
                sentry::Level::Warning,
            )
        },
    );
}

/// Wallet id candidates, the Monero address and its generated flag, read by shape out of a
/// config file that no longer parses: the damage is usually a stray byte somewhere inside the
/// file, so nothing here parses JSON. Control characters and replacement characters from a
/// lossy decode are dropped first. Ids are the six alphanumerics `rand_utils::get_rand_string`
/// mints, and the config holds each in two places, `tari_wallets` and `tari_wallet_details.id`,
/// so one damaged copy still leaves the other. When a key name is what got damaged, every
/// quoted six-character token in the file is a candidate instead, and the keyring sorts out
/// the strays. A damaged Monero address is simply absent, never a reason to lose the seed.
pub(crate) fn scrape_wallet_config(raw: &[u8]) -> (Vec<WalletId>, Option<String>, bool) {
    let text: String = String::from_utf8_lossy(raw)
        .chars()
        .filter(|c| !c.is_control() && *c != '\u{FFFD}')
        .collect();
    let id = Regex::new(r#""([A-Za-z0-9]{6})""#).expect("static regex");
    let wallet_list = Regex::new(r#""tari_wallets"\s*:\s*\[([^\]]*)\]"#).expect("static regex");
    let details_id =
        Regex::new(r#""tari_wallet_details"\s*:\s*\{\s*"id"\s*:\s*("[A-Za-z0-9]{6}")"#)
            .expect("static regex");
    let mut candidates: Vec<WalletId> = Vec::new();
    if let Some(list) = wallet_list.captures(&text) {
        push_quoted_ids(&mut candidates, &id, &list[1]);
    }
    if let Some(details) = details_id.captures(&text) {
        push_quoted_ids(&mut candidates, &id, &details[1]);
    }
    if candidates.is_empty() {
        push_quoted_ids(&mut candidates, &id, &text);
    }

    let monero = Regex::new(r#""monero_address"\s*:\s*"([48][1-9A-HJ-NP-Za-km-z]{94})""#)
        .expect("static regex");
    let monero_address = monero.captures(&text).map(|found| found[1].to_string());
    let generated = Regex::new(r#""monero_address_is_generated"\s*:\s*true"#)
        .expect("static regex")
        .is_match(&text);
    (candidates, monero_address, generated)
}

/// Every distinct quoted id in `quoted`, in order, appended once. The Monero seed's entry is
/// never a candidate: the keyring would verify it and restore the Monero seed as a Tari wallet.
fn push_quoted_ids(candidates: &mut Vec<WalletId>, id: &Regex, quoted: &str) {
    for found in id.captures_iter(quoted) {
        let wallet_id = WalletId::new(found[1].to_string());
        if wallet_id.as_str() != MONERO_WALLET_ID && !candidates.contains(&wallet_id) {
            candidates.push(wallet_id);
        }
    }
}

/// True when the stored Tari seed can be read without a PIN, including legacy 24-byte seeds.
pub(crate) fn seed_is_plain(encrypted_seed: &[u8]) -> bool {
    decode_plain_seed(encrypted_seed).is_ok()
}

/// Moves the unreadable config and its backup into `recovery/` beside the config, where they
/// stop counting as evidence of a previous wallet but stay available to support.
pub(crate) fn move_unreadable_wallet_config_to_recovery(config_dir: &Path) -> std::io::Result<()> {
    let recovery_dir = config_dir.join("recovery");
    std::fs::create_dir_all(&recovery_dir)?;
    for entry in std::fs::read_dir(config_dir)?.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with("config_wallet.json.corrupt.")
            || name_str == "config_wallet.json.backup"
        {
            std::fs::rename(entry.path(), recovery_dir.join(&name))?;
        }
    }
    Ok(())
}

/// Constant Sentry message for the user's start fresh; whether a Monero seed was replaced
/// travels as a tag.
const START_FRESH: &str = "Starting fresh with a new wallet on the user's request";

/// The dialog's start fresh, on the user's click. The files that make
/// `refuse_if_previous_wallet_evident` block go to `recovery/`, a new Monero seed overwrites
/// the `monero` keyring entry whatever it held (plain, PIN-enciphered or unreadable), and a
/// config with no Tari wallet gets a new one under a new id. No existing Tari keyring entry is
/// read or touched. The caller brings the new wallet up.
pub(crate) async fn discard_unreadable_wallet_config(
    app_handle: &AppHandle,
) -> Result<(), anyhow::Error> {
    // Only reachable from the dialog shown when setup could not bring a wallet up. With one
    // loaded, the command would overwrite the live Monero seed, so it refuses.
    if InternalWallet::is_initialized() {
        return Err(anyhow!(
            "A wallet is already loaded, refusing to start fresh over it"
        ));
    }
    // Nor may it run before setup has actually refused with the dialog's problem, e.g. while a
    // healthy wallet is still loading. Taking the flag makes each offer good for one run, so two
    // overlapping calls cannot both overwrite the Monero seed; a failed run hands it back.
    if !START_FRESH_OFFERED.swap(false, Ordering::SeqCst) {
        return Err(anyhow!(
            "Setup has not refused to create a wallet, refusing to start fresh"
        ));
    }
    let result = start_fresh(app_handle).await;
    if result.is_err() {
        START_FRESH_OFFERED.store(true, Ordering::SeqCst);
    }
    result
}

async fn start_fresh(app_handle: &AppHandle) -> Result<(), anyhow::Error> {
    let config_path = ConfigWallet::_get_config_path();
    let config_dir = config_path
        .parent()
        .ok_or_else(|| anyhow!("The wallet config path has no parent directory"))?;
    move_unreadable_wallet_config_to_recovery(config_dir)?;

    let monero_replaced = {
        let _monero_credential = MONERO_CREDENTIAL_LOCK.lock().await;
        // Any answer other than NoEntry means the keyring holds something under `monero`.
        let monero_replaced = !matches!(
            CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()))
                .get_credentials()
                .await,
            Err(CredentialError::NoEntry(_))
        );
        // The user's click on start fresh is the consent to replace the Monero seed: the
        // dialog tells them a new Monero wallet replaces the previous one. Keeping copies of old
        // seeds in new keyring entries is out of scope (tari-project/universe#3510).
        InternalWallet::store_monero_seed(generate_monero_seed()?).await?;
        monero_replaced
    };

    if ConfigWallet::content().await.tari_wallets().is_empty() {
        InternalWallet::add_tari_wallet(app_handle, CipherSeed::random(), None).await?;
    }

    let start_fresh_monero = if monero_replaced { "replaced" } else { "new" };
    log::warn!(target: LOG_TARGET_APP_LOGIC, "{START_FRESH}: monero {start_fresh_monero}");
    sentry::with_scope(
        |scope| scope.set_tag("start_fresh_monero", start_fresh_monero),
        || sentry::capture_message(START_FRESH, sentry::Level::Warning),
    );
    Ok(())
}

/// Fills a blank Monero address from the seed the keyring already holds, and persists it. A set
/// address, a missing credential or a PIN-enciphered seed leave it as it is; a new seed is never
/// minted here.
pub(crate) async fn restore_blank_monero_address(
    monero_address: String,
) -> Result<String, anyhow::Error> {
    if !monero_address.is_empty() {
        return Ok(monero_address);
    }
    let credential = CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()))
        .get_credentials()
        .await;
    let Some(address) = plain_monero_seed_address(credential) else {
        return Ok(monero_address);
    };
    ConfigWallet::update_field(
        ConfigWalletContent::set_generated_monero_address,
        address.clone(),
    )
    .await?;
    Ok(address)
}

/// The address of a Monero seed stored in plain form. Enciphering changes the length, so only a
/// 32-byte seed is derived without a PIN.
pub(crate) fn plain_monero_seed_address(
    credential: Result<Credential, CredentialError>,
) -> Option<String> {
    let credential = credential.ok()?;
    let Ok(seed_bytes) = <[u8; 32]>::try_from(credential.encrypted_seed.as_slice()) else {
        log::warn!(target: LOG_TARGET_APP_LOGIC, "[plain_monero_seed_address] the Monero seed is PIN-enciphered, its address cannot be restored");
        return None;
    };
    MoneroSeed::new(seed_bytes).to_address::<Mainnet>().ok()
}

/// Derives the Monero mainnet address from a stored Monero credential, unlocking a PIN-enciphered
/// seed when `pin_password` is provided.
pub(crate) fn monero_seed_address_with_pin(
    credential: Result<Credential, CredentialError>,
    pin_password: Option<&SafePassword>,
) -> Option<String> {
    let credential = credential.ok()?;
    if let Ok(seed_bytes) = <[u8; 32]>::try_from(credential.encrypted_seed.as_slice()) {
        return MoneroSeed::new(seed_bytes).to_address::<Mainnet>().ok();
    }
    let pin_password = pin_password?;
    let decrypted = cryptography::decrypt(&credential.encrypted_seed, pin_password).ok()?;
    let seed_bytes = <[u8; 32]>::try_from(decrypted.as_slice()).ok()?;
    MoneroSeed::new(seed_bytes).to_address::<Mainnet>().ok()
}

#[derive(Clone)]
struct OrphanedWalletEntry {
    candidate: OrphanedWalletCandidate,
    encrypted_seed: Hidden<Vec<u8>>,
    unlocked_pin: Option<SafePassword>,
}

static ORPHANED_WALLET_RECOVERY: std::sync::LazyLock<RwLock<Option<Vec<OrphanedWalletEntry>>>> =
    std::sync::LazyLock::new(|| RwLock::new(None));

static RECOVERY_PIN: std::sync::LazyLock<std::sync::Mutex<Option<SafePassword>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

fn set_recovery_pin(pin: Option<SafePassword>) {
    if let Ok(mut guard) = RECOVERY_PIN.lock() {
        *guard = pin;
    }
}

fn take_recovery_pin() -> Option<SafePassword> {
    RECOVERY_PIN.lock().ok()?.take()
}

pub(crate) async fn clear_orphaned_wallet_recovery_state() {
    set_recovery_pin(None);
    *ORPHANED_WALLET_RECOVERY.write().await = None;
}

/// Sorts discovered Tari wallet credentials into plain entries (whose Tari address is derived
/// immediately) followed by PIN-encrypted entries (whose address stays `None` until unlocked),
/// preserving the caller's ordering within each group.
pub(crate) async fn classify_orphaned_wallet_candidates(
    entries: Vec<(WalletId, Credential)>,
) -> Vec<(OrphanedWalletCandidate, Vec<u8>)> {
    let mut plain_entries = Vec::new();
    let mut pin_entries = Vec::new();

    for (wallet_id, credential) in entries {
        if credential.encrypted_seed.is_empty() {
            continue;
        }
        if let Ok(seed) = decode_plain_seed(&credential.encrypted_seed) {
            if let Ok(details) =
                InternalWallet::get_tari_wallet_details(wallet_id.clone(), seed).await
            {
                plain_entries.push((
                    OrphanedWalletCandidate {
                        id: wallet_id,
                        pin_protected: false,
                        tari_address_base58: Some(details.tari_address.to_base58()),
                        tari_address_emoji: Some(details.tari_address.to_emoji_string()),
                    },
                    credential.encrypted_seed,
                ));
            }
        } else {
            pin_entries.push((
                OrphanedWalletCandidate {
                    id: wallet_id,
                    pin_protected: true,
                    tari_address_base58: None,
                    tari_address_emoji: None,
                },
                credential.encrypted_seed,
            ));
        }
    }

    plain_entries.extend(pin_entries);
    plain_entries
}

/// Tries `pin` against each PIN-enciphered seed blob and returns the `(WalletId, CipherSeed)`
/// pairs that authenticated and decrypted.
pub(crate) fn decrypt_orphaned_wallet_entries(
    entries: &[(WalletId, Vec<u8>)],
    pin: &SafePassword,
) -> Vec<(WalletId, CipherSeed)> {
    entries
        .iter()
        .filter_map(|(wallet_id, encrypted_seed)| {
            CipherSeed::from_enciphered_bytes(encrypted_seed, Some(pin.clone()))
                .ok()
                .map(|seed| (wallet_id.clone(), seed))
        })
        .collect()
}

/// Applies the chosen orphaned wallet id and its `pin_locked` state to `ConfigWalletContent`.
pub(crate) fn adopt_orphaned_wallet_in_config(
    content: &mut ConfigWalletContent,
    (wallet_id, pin_locked): (WalletId, bool),
) -> &mut ConfigWalletContent {
    content.set_tari_wallets(vec![wallet_id]);
    content.set_tari_wallet_details(None);
    let mut pin_locker_state = PinLockerState::default();
    pin_locker_state.set_pin_locked(pin_locked);
    content.set_pin_locker_state(pin_locker_state)
}

async fn refuse_if_orphaned_wallet_credentials_found() -> Result<(), anyhow::Error> {
    let wallet_ids = match CredentialManager::enumerate_tari_wallet_ids() {
        Ok(ids) => ids,
        Err(e) => {
            log::warn!(
                target: LOG_TARGET_APP_LOGIC,
                "[refuse_if_orphaned_wallet_credentials_found] Could not enumerate credential store: {}",
                credential_error_tag(&e)
            );
            return Ok(());
        }
    };
    if wallet_ids.is_empty() {
        return Ok(());
    }

    let mut raw_entries = Vec::new();
    for wallet_id in wallet_ids {
        if let Ok(credential) = CredentialManager::new_default(wallet_id.clone())
            .get_credentials()
            .await
        {
            raw_entries.push((wallet_id, credential));
        }
    }

    let classified = classify_orphaned_wallet_candidates(raw_entries).await;
    if classified.is_empty() {
        return Ok(());
    }

    let mut state_entries = Vec::with_capacity(classified.len());
    let mut candidates = Vec::with_capacity(classified.len());
    for (candidate, encrypted_seed) in classified {
        candidates.push(candidate.clone());
        state_entries.push(OrphanedWalletEntry {
            candidate,
            encrypted_seed: Hidden::hide(encrypted_seed),
            unlocked_pin: None,
        });
    }

    let payload = OrphanedWalletRecoveryPayload { candidates };
    let (plain_count, pin_count) = payload.plain_and_pin_counts();

    START_FRESH_OFFERED.store(true, Ordering::SeqCst);
    *ORPHANED_WALLET_RECOVERY.write().await = Some(state_entries);

    log::error!(
        target: LOG_TARGET_APP_LOGIC,
        "{PREVIOUS_WALLET_EVIDENT}: orphaned_keyring_credentials (plain={plain_count}, pin={pin_count})"
    );
    sentry::with_scope(
        |scope| {
            scope.set_tag("previous_wallet_evidence", "orphaned_keyring_credentials");
            scope.set_tag("orphaned_plain_candidates", plain_count.to_string());
            scope.set_tag("orphaned_pin_candidates", pin_count.to_string());
        },
        || sentry::capture_message(PREVIOUS_WALLET_EVIDENT, sentry::Level::Error),
    );

    Err(anyhow::Error::new(payload))
}

pub(crate) async fn list_orphaned_wallet_candidates() -> Vec<OrphanedWalletCandidate> {
    ORPHANED_WALLET_RECOVERY
        .read()
        .await
        .as_ref()
        .map(|entries| entries.iter().map(|e| e.candidate.clone()).collect())
        .unwrap_or_default()
}

/// Tries `pin` against every PIN-protected orphaned wallet candidate off the UI thread, without
/// touching `PinManager::validate_pin` or setting `pin_locked` on the empty config.
pub(crate) async fn unlock_orphaned_wallet_candidates(
    pin: SafePassword,
) -> Result<Vec<OrphanedWalletCandidate>, anyhow::Error> {
    let encrypted_pairs: Vec<(WalletId, Vec<u8>)> = {
        let guard = ORPHANED_WALLET_RECOVERY.read().await;
        let entries = guard
            .as_ref()
            .ok_or_else(|| anyhow!("No orphaned wallet recovery is in progress"))?;
        entries
            .iter()
            .filter(|entry| entry.candidate.pin_protected)
            .map(|entry| {
                (
                    entry.candidate.id.clone(),
                    entry.encrypted_seed.reveal().clone(),
                )
            })
            .collect()
    };

    if encrypted_pairs.is_empty() {
        return Err(anyhow!("No PIN-protected wallet candidates to unlock"));
    }

    let pin_for_decrypt = pin.clone();
    let unlocked = tokio::task::spawn_blocking(move || {
        decrypt_orphaned_wallet_entries(&encrypted_pairs, &pin_for_decrypt)
    })
    .await
    .map_err(|e| anyhow!("PIN decryption task failed: {e}"))?;

    if unlocked.is_empty() {
        return Err(anyhow!("Wrong PIN entered!"));
    }

    let mut derived_addresses = Vec::with_capacity(unlocked.len());
    for (wallet_id, seed) in unlocked {
        let details = InternalWallet::get_tari_wallet_details(wallet_id.clone(), seed).await?;
        derived_addresses.push((
            wallet_id,
            details.tari_address.to_base58(),
            details.tari_address.to_emoji_string(),
        ));
    }

    let mut guard = ORPHANED_WALLET_RECOVERY.write().await;
    let entries = guard
        .as_mut()
        .ok_or_else(|| anyhow!("No orphaned wallet recovery is in progress"))?;
    for (wallet_id, base58, emoji) in derived_addresses {
        if let Some(entry) = entries.iter_mut().find(|e| e.candidate.id == wallet_id) {
            entry.candidate.tari_address_base58 = Some(base58);
            entry.candidate.tari_address_emoji = Some(emoji);
            entry.unlocked_pin = Some(pin.clone());
        }
    }

    Ok(entries.iter().map(|e| e.candidate.clone()).collect())
}

/// Adopts the chosen orphaned `<wallet_id>` into `ConfigWallet`, restores the `monero` keyring
/// entry (plain or unlocked with the same PIN), and prepares `RECOVERY_PIN` so the caller's
/// `InternalWallet::initialize_with_seed` backfills `tari_wallet_details` in place.
pub(crate) async fn restore_orphaned_wallet_candidate(
    wallet_id: WalletId,
) -> Result<bool, anyhow::Error> {
    if InternalWallet::is_initialized() {
        return Err(anyhow!(
            "A wallet is already loaded, refusing to restore over it"
        ));
    }

    let (pin_protected, unlocked_pin) = {
        let guard = ORPHANED_WALLET_RECOVERY.read().await;
        let entries = guard
            .as_ref()
            .ok_or_else(|| anyhow!("No orphaned wallet recovery is in progress"))?;
        let entry = entries
            .iter()
            .find(|e| e.candidate.id == wallet_id)
            .ok_or_else(|| anyhow!("Selected wallet is not an offered recovery candidate"))?;
        if entry.candidate.pin_protected && entry.unlocked_pin.is_none() {
            return Err(anyhow!("Enter the PIN for this wallet before restoring it"));
        }
        (entry.candidate.pin_protected, entry.unlocked_pin.clone())
    };

    let credential = CredentialManager::new_default(wallet_id.clone())
        .get_credentials()
        .await?;
    let pin_locked = !seed_is_plain(&credential.encrypted_seed);
    if pin_locked && unlocked_pin.is_none() {
        return Err(anyhow!("Enter the PIN for this wallet before restoring it"));
    }

    ConfigWallet::update_field(adopt_orphaned_wallet_in_config, (wallet_id, pin_locked)).await?;

    let current_monero = ConfigWallet::content().await.monero_address().clone();
    let restored_monero = restore_blank_monero_address(current_monero).await?;
    if restored_monero.is_empty()
        && let Some(ref pin) = unlocked_pin
    {
        let monero_credential =
            CredentialManager::new_default(WalletId::new(MONERO_WALLET_ID.to_string()))
                .get_credentials()
                .await;
        let pin_clone = pin.clone();
        let derived_monero = tokio::task::spawn_blocking(move || {
            monero_seed_address_with_pin(monero_credential, Some(&pin_clone))
        })
        .await
        .ok()
        .flatten();
        if let Some(address) = derived_monero {
            ConfigWallet::update_field(ConfigWalletContent::set_generated_monero_address, address)
                .await?;
            let _ = InternalWallet::upgrade_monero_seed_cipher(pin).await;
        }
    }

    set_recovery_pin(unlocked_pin);

    let outcome = if pin_protected || pin_locked {
        "orphaned_wallet_recovered_pin"
    } else {
        "orphaned_wallet_recovered_plain"
    };
    log::warn!(target: LOG_TARGET_APP_LOGIC, "[restore_orphaned_wallet_candidate] {outcome}");
    sentry::with_scope(
        |scope| scope.set_tag("previous_wallet_evidence", outcome),
        || {
            sentry::capture_message(
                "Orphaned wallet recovered from the OS credential store",
                sentry::Level::Warning,
            )
        },
    );

    Ok(pin_locked)
}

pub(crate) async fn rollback_failed_orphaned_wallet_restore() {
    set_recovery_pin(None);
    let _ = ConfigWallet::update_field(
        |content, ()| {
            content.set_tari_wallets(Vec::new());
            content.set_tari_wallet_details(None);
            content.set_pin_locker_state(PinLockerState::default())
        },
        (),
    )
    .await;
}

/// Evidence that this machine already held a Tari wallet, as an enum-like tag. Only files that
/// name a Tari wallet count: a seedless user reverting to an internal wallet has a Monero
/// credential and a wallet data directory but no seed to lose, and must still be let through.
/// A config moved aside as unreadable is checked first: it is the most specific thing that can
/// have happened, and every other kind of evidence is a side effect of it.
pub(crate) fn previous_wallet_files(
    config_backup: &Path,
    legacy_wallet_config: &Path,
) -> Option<&'static str> {
    if config_moved_aside(config_backup).is_some() {
        return Some("wallet_config_unreadable");
    }
    if backup_names_a_wallet(config_backup) {
        return Some("config_backup");
    }
    if legacy_wallet_config.exists() {
        return Some("legacy_wallet_config");
    }
    None
}

/// The name of a `config_wallet.json.corrupt.<timestamp>` sitting beside the backup: startup
/// found the config unreadable and renamed it, so this machine held a wallet. The name holds a
/// timestamp, never a wallet id, so it is safe to show.
fn config_moved_aside(config_backup: &Path) -> Option<String> {
    let entries = std::fs::read_dir(config_backup.parent()?).ok()?;
    entries.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.starts_with("config_wallet.json.corrupt.")
            .then_some(name)
    })
}

/// True when the wallet config backup names a Tari wallet, by id or by cached details, or
/// cannot be parsed at all. A first launch that failed before creating a wallet names neither,
/// which is not evidence.
fn backup_names_a_wallet(config_backup: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(config_backup) else {
        return false;
    };
    match serde_json::from_str::<serde_json::Value>(&contents) {
        Ok(content) => {
            let has_wallet_id = content
                .get("tari_wallets")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|wallets| !wallets.is_empty());
            has_wallet_id
                || content
                    .get("tari_wallet_details")
                    .is_some_and(|d| !d.is_null())
        }
        Err(_) => true,
    }
}

/// Names why the legacy wallet config must be kept, or `None` when the wallet the config now uses
/// is the legacy wallet itself and the file is no longer the only copy of its seed.
pub(crate) fn legacy_config_keep_reason(
    legacy_address_base58: &str,
    first_wallet: Option<&WalletId>,
    selected: Option<&TariWalletDetails>,
) -> Option<&'static str> {
    let Some(selected) = selected else {
        return Some("no_selected_wallet_details");
    };
    if first_wallet != Some(&selected.id) {
        return Some("selected_wallet_is_not_the_first_wallet");
    }
    if selected.tari_address.to_base58() != legacy_address_base58 {
        return Some("address_mismatch");
    }
    None
}

/// Plaintext (CBOR) seed fallback written by pre-keyring versions, see `LegacyCredentialManager`.
pub(crate) const LEGACY_FALLBACK_FILE_NAME: &str = "credentials_backup.bin";
/// Pre-migration wallet config holding the Tari seed enciphered with the passphrase above.
pub(crate) const LEGACY_WALLET_CONFIG_FILE_NAME: &str = "wallet_config.json";

/// Best-effort zero-overwrite followed by unlink. Returns `Ok(false)` when the file was absent.
/// The entry is inspected with `symlink_metadata`, so a symlink is unlinked without overwriting
/// anything: following it would zero an unrelated target file. Only a regular file is overwritten,
/// and the overwrite is chunked through a fixed 64 KiB zero buffer so a large file cannot make us
/// allocate unbounded memory.
/// The overwrite is defence in depth only; journaled and copy-on-write filesystems may retain
/// old blocks, which is why deletion (not overwrite) is the primary control. An overwrite
/// failure is logged and the unlink still proceeds.
pub(crate) fn wipe_and_remove_file(path: &Path) -> std::io::Result<bool> {
    const ZERO_CHUNK_LEN: usize = 64 * 1024;

    let metadata = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    // `is_file()` on symlink metadata is false for a symlink, so links fall straight through to
    // the unlink below.
    if metadata.is_file()
        && metadata.len() > 0
        && let Err(e) = zero_fill(path, metadata.len(), ZERO_CHUNK_LEN)
    {
        // The overwrite is best effort. Deletion is the primary control, so an overwrite failure
        // must never leave the plaintext file in place.
        log::warn!(target: LOG_TARGET_APP_LOGIC, "Could not overwrite {path:?} before removal, deleting anyway: {e}");
    }
    std::fs::remove_file(path)?;
    Ok(true)
}

fn zero_fill(path: &Path, len: u64, chunk_len: usize) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    let zeros = vec![0u8; chunk_len];
    let mut remaining = len;
    while remaining > 0 {
        let chunk = usize::try_from(remaining)
            .unwrap_or(chunk_len)
            .min(chunk_len);
        file.write_all(&zeros[..chunk])?;
        remaining -= chunk as u64;
    }
    file.sync_all()
}
