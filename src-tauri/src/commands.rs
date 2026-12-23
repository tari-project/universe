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

use crate::airdrop::{get_der_encode_pub_key, get_websocket_key};
use crate::app_in_memory_config::{AppInMemoryConfig, DEFAULT_EXCHANGE_ID, ExchangeMiner};
use crate::auto_launcher::AutoLauncher;
use crate::binaries::{Binaries, BinaryResolver};
use crate::configs::config_core::{
    AirdropTokens, ConfigCore, ConfigCoreContent, canonicalise_ootle_indexer_url,
    check_ootle_indexers_network,
};
use crate::configs::config_mining::{
    ConfigMining, ConfigMiningContent, MiningModeType, PauseOnBatteryModeState,
};
use crate::configs::config_pools::{ConfigPools, ConfigPoolsContent};
use crate::configs::config_ui::{ConfigUI, ConfigUIContent, DisplayMode};
use crate::configs::config_wallet::{ConfigWallet, ConfigWalletContent, WalletId};
use crate::configs::pools::BasePoolData;
use crate::configs::pools::{cpu_pools::CpuPool, gpu_pools::GpuPool};
use crate::configs::trait_config::ConfigImpl;
use crate::consts::DEFAULT_SYSTEM_LOCALE_FALLBACK;
use crate::event_scheduler::{EventScheduler, SchedulerEventTiming, SchedulerEventType};
use crate::events::ConnectionStatusPayload;
use crate::events_emitter::EventsEmitter;
use crate::events_manager::EventsManager;
use crate::internal_wallet::{
    InternalWallet, mnemonic_to_tari_cipher_seed, owned_wallet_for_pin_recovery,
};
use crate::mining::cpu::manager::CpuManager;
use crate::mining::gpu::consts::GpuMinerType;
use crate::mining::gpu::manager::GpuManager;
use crate::mining::pools::PoolManagerInterfaceTrait;
use crate::mining::pools::cpu_pool_manager::CpuPoolManager;
use crate::mining::pools::gpu_pool_manager::GpuPoolManager;
use crate::network_utils::NetworkExt;
use crate::node::node_adapter::BaseNodeStatus;
use crate::node::node_manager::NodeType;
use crate::ootle::{Conversion, L2Burn, L2WalletState, OotleWalletManager};
use crate::pin::PinManager;
use crate::release_notes::ReleaseNotes;
use crate::setup::setup_manager::{SetupManager, SetupPhase};
use crate::shutdown_manager::{ShutdownManager, ShutdownMode};
use crate::system_dependencies::system_dependencies_manager::SystemDependenciesManager;
use crate::systemtray_manager::{SystemTrayEvents, SystemTrayManager};
use crate::tapplets::interface::ActiveTapplet;
use crate::tapplets::tapplet_server::start_tapplet;
use crate::tasks_tracker::TasksTrackers;
use crate::tor_adapter::{TorConfig, normalize_bridge_line};
use crate::utils::address_utils::verify_send;
use crate::utils::app_flow_utils::FrontendReadyChannel;
use crate::wallet::minotari_wallet::MinotariWalletManager;
use crate::wallet::minotari_wallet::{BurnReceipt, SendReceipt, StalledTransaction};
use crate::wallet::send_gate::{
    EffectivePaymentId, GatedBurnRequest, GatedL2ConvertRequest, GatedL2SendRequest,
    GatedSendRequest, SendOrigin, gated_abandon, gated_burn, gated_l2_claim, gated_l2_convert,
    gated_l2_send, gated_send, max_l2_conversion, resolve_effective_payment_id,
};
use crate::wallet::wallet_types::TariAddressVariants;
use crate::{LOG_TARGET_APP_LOGIC, UniverseAppState, airdrop};

use base64::prelude::*;

use crate::node::data_location::update_data_location;
use crate::wallet::minotari_wallet::balance_tracker::BalanceTracker;
use log::{debug, error, info, warn};
use minotari_wallet::DisplayedTransaction;
use monero_address_creator::Seed as MoneroSeed;
use monero_address_creator::network::Mainnet;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fmt::Debug;
use std::fs::{File, read_dir, remove_dir_all, remove_file};
use std::path::Path;
use std::str::FromStr;
use std::sync::atomic::Ordering;
use std::thread::sleep;
use std::time::{Duration, Instant};
use tari_common::configuration::Network;
use tari_common_types::seeds::mnemonic::{Mnemonic, MnemonicLanguage};
use tari_common_types::tari_address::dual_address::DualAddress;
use tari_common_types::tari_address::{TariAddress, TariAddressFeatures};
use tari_transaction_components::tari_amount::{MicroMinotari, Minotari};
use tauri::Manager;
use tauri::ipc::InvokeError;

const MAX_ACCEPTABLE_COMMAND_TIME: Duration = Duration::from_secs(1);
const LOG_TARGET_WEB: &str = "tari::universe::web";

#[derive(Debug, Serialize)]
pub struct ApplicationsInformation {
    version: String,
    port: Option<u16>,
}

#[derive(Debug, Serialize)]
pub struct ApplicationsVersions {
    tari_universe: ApplicationsInformation,
    xmrig: ApplicationsInformation,
    minotari_node: ApplicationsInformation,
    mm_proxy: ApplicationsInformation,
    lolminer: ApplicationsInformation,
    tariminer: ApplicationsInformation,
    bridge: ApplicationsInformation,
}

#[derive(Deserialize, Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct SignWsDataResponse {
    pub signature: String,
    pub pub_key: String,
}

#[tauri::command]
pub async fn select_exchange_miner(
    app_handle: tauri::AppHandle,
    exchange_miner: ExchangeMiner,
    mining_address: String,
) -> Result<(), String> {
    let new_external_tari_address =
        TariAddress::from_str(&mining_address).map_err(|e| format!("Invalid Tari address: {e}"))?;

    // Validate PIN if pin locked
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(|e| e.to_string())?;

    match InternalWallet::initialize_seedless(Some(new_external_tari_address)).await {
        Ok(_) => {
            log::info!(target: LOG_TARGET_APP_LOGIC, "Internal wallet initialized successfully after \"select_exchange_miner\"");
        }
        Err(e) => {
            // Handle this critical error
            error!(target: LOG_TARGET_APP_LOGIC, "Error loading internal wallet: {e:?}");
        }
    }

    ConfigCore::update_field(
        ConfigCoreContent::set_exchange_id,
        exchange_miner.id.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    EventsEmitter::emit_exchange_id_changed(exchange_miner.id.clone()).await;

    tauri::async_runtime::spawn(async move {
        SetupManager::get_instance()
            .restart_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
            .await;
    });

    Ok(())
}

#[tauri::command]
pub async fn frontend_ready(
    app: tauri::AppHandle,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<(), String> {
    // In test mode every page load calls frontend_ready after registering
    // its event listeners — replay the cached backend state so fresh
    // Playwright contexts see current (real) module/config/wallet state,
    // and emit a fresh CloseSplashscreen: setup completed long ago, and a
    // page stuck on the splash can't be driven. Deliberately before the
    // once-guard: it must run for every page.
    #[cfg(feature = "test-mode")]
    {
        crate::headless::replay_state_snapshot(&app).await;
        EventsEmitter::emit_close_splashscreen().await;
    }

    static FRONTEND_READY_CALLED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if FRONTEND_READY_CALLED.load(Ordering::SeqCst) {
        return Ok(());
    }
    FRONTEND_READY_CALLED.store(true, Ordering::SeqCst);

    EventsEmitter::load_app_handle(app.clone()).await;
    FrontendReadyChannel::current().set_ready();

    if *ConfigCore::content().await.show_window_on_startup() {
        match app.get_webview_window("main") {
            Some(window) => {
                if let Err(err) = window.show() {
                    error!(target: LOG_TARGET_APP_LOGIC, "Couldn't show the main window on startup {err:?}");
                }
            }
            None => {
                error!(target: LOG_TARGET_APP_LOGIC, "Could not find main window to show on startup");
            }
        }
    }

    let state_inner = state.inner().clone();

    TasksTrackers::current()
        .common
        .get_task_tracker()
        .await
        .spawn(async move {
            // Give the splash screen a few seconds to show before closing it
            sleep(Duration::from_secs(3));
            EventsEmitter::emit_close_splashscreen().await;
            // In test mode the release-notes dialog would land on whichever
            // test page happens to trigger the once-guard, seconds after it
            // finished dialog dismissal — a nondeterministic overlay that
            // blocks clicks. Suppress it; it is not part of any E2E flow.
            if !cfg!(feature = "test-mode") {
                let _unused = ReleaseNotes::current()
                    .handle_release_notes_event_emit(state_inner, app)
                    .await;
            }
        });

    Ok(())
}

#[tauri::command]
pub async fn download_and_start_installer(id: String) -> Result<(), String> {
    let timer = Instant::now();

    SystemDependenciesManager::get_instance()
        .download_and_install_missing_dependencies(id)
        .await
        .map_err(|e| e.to_string())?;

    SystemDependenciesManager::get_instance()
        .validate_dependencies()
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "download_and_start_installer took too long: {:?}",
            timer.elapsed()
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn exit_application(
    _window: tauri::Window,
    app: tauri::AppHandle,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<(), String> {
    // When exit is called from here I can see that it triggers the RunEvent::Exit without triggering the RunEvent::ExitRequested before
    // Cleaning up processes in RunEvent::Exit is not reliable as it does not always get triggered properly so we doing it here

    info!(target: LOG_TARGET_APP_LOGIC, "Exit application command received, shutting down processes...");

    crate::mcp::server::McpServerManager::stop().await;
    info!(target: LOG_TARGET_APP_LOGIC, "MCP server stopped.");

    let _unused = GpuManager::write().await.stop_mining().await;
    info!(target: LOG_TARGET_APP_LOGIC, "GPU Mining stopped.");

    let _unused = CpuManager::write().await.stop_mining().await;
    info!(target: LOG_TARGET_APP_LOGIC, "CPU Mining stopped.");

    TasksTrackers::current().stop_all_processes().await;
    GpuManager::read().await.on_app_exit().await;
    CpuManager::read().await.on_app_exit().await;
    state.tor_manager.on_app_exit().await;
    state.node_manager.on_app_exit().await;

    app.exit(0);
    Ok(())
}

/// Extracts obfs4 bridge lines from the bridges.torproject.org HTML page.
/// The page HTML-escapes the lines (`+` in `cert=` becomes `&#43;`), so they
/// are decoded here. Otherwise Tor rejects the cert and never bootstraps.
fn parse_tor_bridges_html(html: &str) -> Result<Vec<String>, String> {
    let re = Regex::new(r"obfs4.*?<br/>").map_err(|e| e.to_string())?;
    Ok(re
        .find_iter(html)
        .map(|m| normalize_bridge_line(m.as_str().trim_end_matches("<br/>")))
        .filter(|bridge| !bridge.is_empty())
        .collect())
}

#[tauri::command]
pub async fn fetch_tor_bridges() -> Result<Vec<String>, String> {
    let timer = Instant::now();
    let res_html = reqwest::get("https://bridges.torproject.org/bridges?transport=obfs4")
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;

    let bridges = parse_tor_bridges_html(&res_html)?;
    info!(target: LOG_TARGET_APP_LOGIC, "Fetched default bridges: {bridges:?}");
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "fetch_default_tor_bridges took too long: {:?}", timer.elapsed());
    }
    Ok(bridges)
}

#[tauri::command]
pub async fn get_app_in_memory_config(
    _window: tauri::Window,
    state: tauri::State<'_, UniverseAppState>,
    _app: tauri::AppHandle,
) -> Result<AppInMemoryConfig, ()> {
    let timer = Instant::now();
    let res = state.in_memory_config.read().await.clone();
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "get_app_in_memory_config took too long: {:?}",
            timer.elapsed()
        );
    }
    Ok(res)
}

#[tauri::command]
pub async fn get_applications_versions(
    state: tauri::State<'_, UniverseAppState>,
    app: tauri::AppHandle,
) -> Result<ApplicationsVersions, String> {
    let timer = Instant::now();
    let binary_resolver = BinaryResolver::current();

    let mmp_port = &state.mm_proxy_manager.get_port().await;
    // let cpu_miner = &state.cpu_miner.read().await;
    // let xmrig_port = &cpu_miner.get_port().await;
    // let gpu_miner = &state.gpu_miner.read().await;
    // let xtr_port = gpu_miner.get_port().await;
    let node_manager = &state.node_manager;
    let node_port = node_manager
        .clone()
        .get_grpc_port()
        .await
        .expect("Could not get grpc_address");

    let tari_universe_version = app.package_info().version.clone();
    let xmrig_version = binary_resolver.get_binary_version(Binaries::Xmrig).await;

    let minotari_node_version = binary_resolver
        .get_binary_version(Binaries::MinotariNode)
        .await;
    let mm_proxy_version = binary_resolver
        .get_binary_version(Binaries::MergeMiningProxy)
        .await;
    let lolminer_version = binary_resolver.get_binary_version(Binaries::LolMiner).await;
    let tariminer_version = binary_resolver
        .get_binary_version(Binaries::TariMiner)
        .await;
    let bridge_version = binary_resolver
        .get_binary_version(Binaries::BridgeTapplet)
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "get_applications_versions took too long: {:?}",
            timer.elapsed()
        );
    }

    Ok(ApplicationsVersions {
        tari_universe: ApplicationsInformation {
            version: tari_universe_version.to_string(),
            port: None,
        },
        minotari_node: ApplicationsInformation {
            version: minotari_node_version,
            port: Some(node_port),
        },
        xmrig: ApplicationsInformation {
            version: xmrig_version,
            // port: Some(*xmrig_port),
            port: Some(0),
        },
        mm_proxy: ApplicationsInformation {
            version: mm_proxy_version,
            port: Some(*mmp_port),
        },
        lolminer: ApplicationsInformation {
            version: lolminer_version,
            port: Some(0),
        },
        tariminer: ApplicationsInformation {
            version: tariminer_version,
            port: Some(0),
        },
        bridge: ApplicationsInformation {
            version: bridge_version,
            port: None,
        },
    })
}

#[tauri::command]
pub async fn get_network(
    _window: tauri::Window,
    _state: tauri::State<'_, UniverseAppState>,
    _app: tauri::AppHandle,
) -> Result<String, ()> {
    Ok(Network::get_current_or_user_setting_or_default().to_string())
}

#[tauri::command]
pub async fn get_monero_seed_words(app_handle: tauri::AppHandle) -> Result<Vec<String>, String> {
    let timer = Instant::now();

    let pin_password = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(|e| e.to_string())?;
    let monero_seed = InternalWallet::get_monero_seed(pin_password)
        .await
        .map_err(|e| e.to_string())?;

    let result = monero_seed.seed_words().map_err(|e| {
        log::error!(target: LOG_TARGET_APP_LOGIC, "get_monero_seed_words: error getting seed words: {e:?}");
        e.to_string()
    });

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "get_monero_seed_words took too long: {:?}", timer.elapsed());
    }
    result
}

#[tauri::command]
pub async fn get_seed_words(app_handle: tauri::AppHandle) -> Result<Vec<String>, String> {
    let timer = Instant::now();

    let tari_cipher_seed = InternalWallet::get_tari_seed_with_prompt(&app_handle, None)
        .await
        .map_err(|e| e.to_string())?;
    let seed_words = tari_cipher_seed
        .to_mnemonic(MnemonicLanguage::English, None)
        .map_err(|e| e.to_string())?;

    let mut res = vec![];
    for i in 0..seed_words.len() {
        match seed_words.get_word(i) {
            Ok(word) => res.push(word.clone()),
            Err(error) => {
                error!(target: LOG_TARGET_APP_LOGIC, "Could not get seed word: {error:?}");
            }
        }
    }

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "get_seed_words took too long: {:?}", timer.elapsed());
    }
    Ok(res)
}

#[tauri::command]
pub async fn set_external_tari_address(
    app_handle: tauri::AppHandle,
    address: String,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
        .await;

    // Validate PIN if pin locked
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let new_external_tari_address =
        TariAddress::from_str(&address).map_err(|e| format!("Invalid Tari address: {e}"))?;
    InternalWallet::initialize_seedless(Some(new_external_tari_address))
        .await
        .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_tari_address took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn confirm_exchange_address(
    address: String,
    app_handle: tauri::AppHandle,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let new_external_tari_address =
        TariAddress::from_str(&address).map_err(|e| format!("Invalid Tari address: {e}"))?;

    InternalWallet::initialize_seedless(Some(new_external_tari_address))
        .await
        .map_err(InvokeError::from_anyhow)?;

    SetupManager::get_instance()
        .mark_exchange_modal_as_completed()
        .await
        .map_err(InvokeError::from_anyhow)?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_exchange_address took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn get_tor_config(
    _window: tauri::Window,
    state: tauri::State<'_, UniverseAppState>,
    _app: tauri::AppHandle,
) -> Result<TorConfig, String> {
    let timer = Instant::now();
    let tor_config = state.tor_manager.get_tor_config().await;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "get_tor_config took too long: {:?}", timer.elapsed());
    }
    Ok(tor_config)
}

/// Reads the current entry guards from Tor's control port. The Tor debug panel calls
/// this when it opens, so it shows the guards Tor is using now rather than the ones
/// read once at startup (Tor picks new guards after a restart).
#[tauri::command]
pub async fn get_tor_entry_guards(
    state: tauri::State<'_, UniverseAppState>,
) -> Result<Vec<String>, String> {
    let timer = Instant::now();
    let entry_guards = state
        .tor_manager
        .get_entry_guards()
        .await
        .map_err(|e| e.to_string())?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "get_tor_entry_guards took too long: {:?}", timer.elapsed());
    }
    Ok(entry_guards)
}

#[tauri::command]
pub async fn get_airdrop_tokens(
    _window: tauri::Window,
    _app: tauri::AppHandle,
) -> Result<Option<AirdropTokens>, String> {
    let timer = Instant::now();
    let airdrop_access_token = ConfigCore::content().await.airdrop_tokens().clone();
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "get_airdrop_tokens took too long: {:?}", timer.elapsed());
    }
    Ok(airdrop_access_token)
}

#[tauri::command]
pub async fn forgot_pin(
    seed_words: Vec<String>,
    monero_seed_words: Option<Vec<String>>,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    let tari_cipher_seed = mnemonic_to_tari_cipher_seed(seed_words)
        .await
        .map_err(|e| e.to_string())?;

    let extracted_wallet_details = InternalWallet::get_tari_wallet_details(
        WalletId::new("nonsense".to_string()),
        tari_cipher_seed.clone(),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Captured once, before the create-PIN dialog, so nothing changed while it is open can
    // redirect which wallet's credentials get rewritten.
    let wallet_config = ConfigWallet::content().await;
    let owned_wallet = owned_wallet_for_pin_recovery(
        &extracted_wallet_details.tari_address,
        wallet_config.tari_wallet_details().clone(),
    )
    .inspect_err(|e| error!(target: LOG_TARGET_APP_LOGIC, "PIN recovery refused: {e}"))?;
    let monero_address_is_generated = *wallet_config.monero_address_is_generated();

    // The Monero credential is enciphered with the forgotten PIN, so recovery replaces it. Words
    // are accepted only when they derive the recorded address; without them the user has asked for
    // a new Monero wallet.
    let monero_seed = match monero_seed_words {
        Some(words) if !words.is_empty() => {
            let seed = MoneroSeed::from_seed_words(&words)
                .map_err(|_| "Monero seed words do not match".to_string())?;
            let address = seed
                .to_address::<Mainnet>()
                .map_err(|_| "Monero seed words do not match".to_string())?;
            if address != *wallet_config.monero_address() {
                error!(target: LOG_TARGET_APP_LOGIC, "Monero seed words do not match the recorded Monero address");
                return Err("Monero seed words do not match".to_string());
            }
            Some(seed)
        }
        _ => None,
    };

    let pin = InternalWallet::recover_forgotten_pin(
        &app_handle,
        tari_cipher_seed.clone(),
        &owned_wallet,
        monero_address_is_generated,
        monero_seed,
    )
    .await
    .map_err(|e| e.to_string())?;
    // The L2 store is encrypted with the forgotten PIN. A failure here leaves the new PIN in
    // place, so running the recovery again retries it.
    let data_dir = app_handle
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?;
    OotleWalletManager::reset_forgotten_pin(&data_dir, &tari_cipher_seed, &pin)
        .await
        .map_err(|e| format!("PIN reset, but Layer 2 could not move to the new PIN: {e}"))?;

    info!(target: LOG_TARGET_APP_LOGIC, "PIN recovery completed successfully");
    Ok(())
}

#[tauri::command]
pub async fn import_seed_words(
    seed_words: Vec<String>,
    app_handle: tauri::AppHandle,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
        .await;
    // The import deletes the wallet folder, and an unmined burn's proof lives in it.
    // Checked once the wallet phase is down, so it sees the rows that are about to go.
    if let Err(e) = MinotariWalletManager::ensure_no_pending_burns() {
        SetupManager::get_instance()
            .resume_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
            .await;
        return Err(InvokeError::from_anyhow(e));
    }

    match InternalWallet::import_tari_seed_words(seed_words, &app_handle).await {
        Ok((wallet_id, _seed_binary)) => {
            ConfigCore::update_field(
                ConfigCoreContent::set_exchange_id,
                DEFAULT_EXCHANGE_ID.to_string(),
            )
            .await
            .map_err(InvokeError::from_anyhow)?;
            EventsEmitter::emit_exchange_id_changed(DEFAULT_EXCHANGE_ID.to_string()).await;
            log::info!(target: LOG_TARGET_APP_LOGIC, "Seed words imported successfully for wallet #{wallet_id:?}");
        }
        Err(e) => {
            error!(target: LOG_TARGET_APP_LOGIC, "Error importing seed words by internal wallet: {e:?}");
            SetupManager::get_instance()
                .resume_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
                .await;
            return Err(InvokeError::from_anyhow(e));
        }
    }

    // The scan state was already reset by the import's side effects; this only has
    // to free the database files before the folder is removed.
    MinotariWalletManager::close_database().await;

    let base_path = app_handle
        .path()
        .app_local_data_dir()
        .map_err(|_| "Could not find wallet data dir".to_string())?;
    crate::wallet::clean_wallet_data_folders(&base_path)
        .await
        .map_err(|e| e.to_string())?;

    SetupManager::get_instance()
        .resume_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "import_seed_words took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn revert_to_internal_wallet(
    _window: tauri::Window,
    app_handle: tauri::AppHandle,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
        .await;

    ConfigWallet::update_field(
        ConfigWalletContent::set_selected_external_tari_address,
        None,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    InternalWallet::initialize_with_seed(&app_handle)
        .await
        .map_err(InvokeError::from_anyhow)?;
    ConfigCore::update_field(
        ConfigCoreContent::set_exchange_id,
        DEFAULT_EXCHANGE_ID.to_string(),
    )
    .await
    .map_err(InvokeError::from_anyhow)?;
    EventsEmitter::emit_exchange_id_changed(DEFAULT_EXCHANGE_ID.to_string()).await;

    tauri::async_runtime::spawn(async move {
        SetupManager::get_instance()
            .resume_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
            .await;
    });

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "revert_to_internal_wallet took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub fn log_web_message(level: String, message: Vec<String>) {
    let joined_message = message.join(" ");
    match level.as_str() {
        "error" => {
            error!(target: LOG_TARGET_WEB, "{joined_message}")
        }
        _ => info!(target: LOG_TARGET_WEB, "{joined_message}"),
    }
}

#[tauri::command]
pub fn open_log_dir(app: tauri::AppHandle) {
    let log_dir = app.path().app_log_dir().expect("Could not get log dir");
    if let Err(e) = open::that(log_dir) {
        error!(target: LOG_TARGET_APP_LOGIC, "Could not open log dir: {e:?}");
    }
}

/// Whether an environment variable is set to a non-empty value. Launchers
/// sometimes export a variable as empty (`DISPLAY=`), which names no display
/// server and must count as absent.
fn env_var_is_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

/// True when the app runs inside a Flatpak sandbox on Wayland with no X11
/// display. The native clipboard plugin (arboard) has no path there: the
/// compositor withholds the privileged data-control protocol from Flatpak
/// clients, so arboard falls back to an X11 server that does not exist and
/// hangs on its connection timeout. The webview Clipboard API is the only
/// way to reach the clipboard in that sandbox.
fn webview_only_clipboard(flatpak_id: bool, wayland_display: bool, display: bool) -> bool {
    flatpak_id && wayland_display && !display
}

#[tauri::command]
pub fn clipboard_needs_webview() -> bool {
    webview_only_clipboard(
        env_var_is_set("FLATPAK_ID"),
        env_var_is_set("WAYLAND_DISPLAY"),
        env_var_is_set("DISPLAY"),
    )
}

async fn reset_app_configs(
    app_handle: &tauri::AppHandle,
    reset_wallet: bool,
) -> Result<(), anyhow::Error> {
    let app_config_dir = app_handle.path().app_config_dir()?;
    let universe_app_configs_dir = app_config_dir
        .join("app_configs")
        .join(Network::get_current().as_key_str());

    reset_configs_dir(&universe_app_configs_dir, reset_wallet)
}

fn reset_configs_dir(
    universe_app_configs_dir: &Path,
    reset_wallet: bool,
) -> Result<(), anyhow::Error> {
    if reset_wallet {
        log::info!(target: LOG_TARGET_APP_LOGIC, "[reset_app_configs] Resetting with wallet.");
        remove_dir_all(universe_app_configs_dir).map_err(|e| {
            error!(target: LOG_TARGET_APP_LOGIC, "[reset_app_configs] Could not remove {universe_app_configs_dir:?} directory: {e:?}");
            anyhow::anyhow!("Could not remove directory: {e}")
        })?;
    } else {
        log::info!(target: LOG_TARGET_APP_LOGIC, "[reset_app_configs] Resetting without wallet.");
        // remove all configs but not "config_wallet.json"
        let config_files = std::fs::read_dir(universe_app_configs_dir)?;
        for entry in config_files {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && path.file_name().unwrap_or_default() != "config_wallet.json" {
                std::fs::remove_file(path)?;
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_lines)]
#[tauri::command]
pub async fn reset_settings(
    reset_wallet: bool,
    app_handle: tauri::AppHandle,
) -> Result<(), String> {
    // Held until the app restarts, so no burn can record a proof between the checks and
    // the deletion. Only Tauri commands and MCP handlers take it, never a task that
    // stop_all_processes waits on, and spends hold it across their own PIN prompt too.
    let _gate = if reset_wallet {
        Some(crate::wallet::send_gate::try_exclusive_permit().map_err(|e| e.to_string())?)
    } else {
        None
    };
    if reset_wallet {
        // Resetting the wallet deletes its folder, and an unmined burn's proof lives in it.
        MinotariWalletManager::ensure_no_pending_burns().map_err(|e| e.to_string())?;
        // Validate PIN if pin locked
        let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
            .await
            .map_err(|e| e.to_string())?;
        log::info!(target: LOG_TARGET_APP_LOGIC, "[reset_settings] Pin successfully validated");
    }

    let _unused = GpuManager::write().await.stop_mining().await;
    let _unused = CpuManager::write().await.stop_mining().await;
    // Match the L2 seed-swap lock order and hold both until restart, so neither
    // enabling L2 nor restarting the wallet phase can reopen a database during deletion.
    let l2_lifecycle = OotleWalletManager::lock_lifecycle().await;
    let _restart = SetupManager::get_instance().restart_safe_lock().await;
    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet])
        .await;
    TasksTrackers::current().stop_all_processes().await;
    MinotariWalletManager::close_database().await;
    OotleWalletManager::close_database(&l2_lifecycle).await;

    let network = Network::get_current_or_user_setting_or_default().as_key_str();
    let app_config_dir = app_handle.path().app_config_dir();
    let app_cache_dir = app_handle.path().app_cache_dir();
    let app_data_dir = app_handle.path().app_data_dir();
    let app_local_data_dir = app_handle.path().app_local_data_dir();

    let dirs_to_remove = [
        app_config_dir,
        app_cache_dir,
        app_data_dir,
        app_local_data_dir,
    ];
    let valid_dir_paths: Vec<String> = dirs_to_remove
        .iter()
        .filter_map(|dir| {
            if let Ok(path) = dir {
                path.to_str().map(|s| s.to_string())
            } else {
                None
            }
        })
        .collect();

    if valid_dir_paths.is_empty() {
        error!(target: LOG_TARGET_APP_LOGIC, "Could not get app directories for {valid_dir_paths:?}");
        return Err("Could not get app directories".to_string());
    }
    if reset_wallet {
        // Re-checked with the wallet stopped and the gate still held, right before deletion.
        MinotariWalletManager::ensure_no_pending_burns().map_err(|e| e.to_string())?;
        debug!(target: LOG_TARGET_APP_LOGIC, "[reset_settings] Clearing all wallets");
        InternalWallet::clear_all_wallets()
            .await
            .map_err(|e| e.to_string())?;
    }
    // handle App Config reset individually
    reset_app_configs(&app_handle, reset_wallet)
        .await
        .map_err(|e| e.to_string())?;

    for dir_path in dirs_to_remove.iter().flatten() {
        reset_data_dir(dir_path, reset_wallet, network)?;
    }

    info!(target: LOG_TARGET_APP_LOGIC, "[reset_settings] Restarting the app");
    app_handle.restart()
}

fn reset_data_dir(dir_path: &Path, reset_wallet: bool, network: &str) -> Result<(), String> {
    let mut folder_block_list = vec!["EBWebView", "app_configs"];
    if !reset_wallet {
        folder_block_list.extend(["minotari-wallet", "ootle-wallet"]);
    }
    if dir_path.exists() {
        for entry in read_dir(dir_path).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                if let Some(file_name) = path.file_name().and_then(|name| name.to_str())
                    && folder_block_list.contains(&file_name)
                {
                    continue;
                }

                let contains_wallet_config =
                    read_dir(&path)
                        .map_err(|e| e.to_string())?
                        .any(|inner_entry| {
                            inner_entry
                                .map(|e| e.file_name() == "wallet_config.json") // legacy wallet config
                                .unwrap_or(false)
                        });

                let is_network_dir = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name == network)
                    .unwrap_or(false);

                if !reset_wallet && contains_wallet_config {
                    continue;
                }
                if reset_wallet && contains_wallet_config && !is_network_dir {
                    continue;
                }

                remove_dir_all(&path).map_err(|e| {
                    error!(target: LOG_TARGET_APP_LOGIC, "[reset_settings] Could not remove {path:?} directory: {e:?}");
                    format!("Could not remove directory: {e}")
                })?;
            } else {
                if !reset_wallet
                    && path
                        .file_name()
                        .is_some_and(|name| name == "credentials_backup.bin")
                {
                    continue;
                }

                remove_file(&path).map_err(|e| {
                    error!(target: LOG_TARGET_APP_LOGIC, "[reset_settings] Could not remove {path:?} file: {e:?}");
                    format!("Could not remove file: {e}")
                })?;
            }
        }
    }
    Ok(())
}

/// The critical problem dialog's start fresh: creates the new wallet, then brings it up in the
/// running app the way `revert_to_internal_wallet` does, so the user never has to restart.
#[tauri::command]
pub async fn discard_unreadable_wallet_config(app_handle: tauri::AppHandle) -> Result<(), String> {
    crate::internal_wallet::discard_unreadable_wallet_config(&app_handle)
        .await
        .map_err(|e| e.to_string())?;

    // Setup left the wallet and CPU mining phases without a wallet; nothing else depends on one.
    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
        .await;
    InternalWallet::initialize_with_seed(&app_handle)
        .await
        .map_err(|e| e.to_string())?;
    ConfigWallet::migrate().await.map_err(|e| e.to_string())?;
    EventsEmitter::emit_wallet_config_loaded(&ConfigWallet::content().await).await;

    tauri::async_runtime::spawn(async move {
        SetupManager::get_instance()
            .resume_phases(vec![SetupPhase::Wallet, SetupPhase::CpuMining])
            .await;
    });
    Ok(())
}

#[tauri::command]
pub async fn restart_application(
    _window: tauri::Window,
    app: tauri::AppHandle,
) -> Result<(), String> {
    app.restart();
}

#[tauri::command]
pub async fn send_feedback(
    feedback: String,
    include_logs: bool,
    _window: tauri::Window,
    state: tauri::State<'_, UniverseAppState>,
    app: tauri::AppHandle,
) -> Result<String, String> {
    let timer = Instant::now();
    let app_log_dir = app.path().app_log_dir().expect("Could not get log dir.");

    let reference = state
        .feedback
        .read()
        .await
        .send_feedback(feedback, include_logs, app_log_dir.clone())
        .await
        .inspect_err(|e| error!("error at send_feedback {e:?}"))
        .map_err(|e| e.to_string())?;
    if timer.elapsed() > Duration::from_secs(60) {
        warn!(target: LOG_TARGET_APP_LOGIC, "send_feedback took too long: {:?}", timer.elapsed());
    }
    Ok(reference)
}

#[tauri::command]
pub async fn set_allow_telemetry(allow_telemetry: bool) -> Result<(), InvokeError> {
    ConfigCore::update_field(ConfigCoreContent::set_allow_telemetry, allow_telemetry)
        .await
        .map_err(InvokeError::from_anyhow)?;
    Ok(())
}

#[tauri::command]
pub async fn set_allow_notifications(allow_notifications: bool) -> Result<(), InvokeError> {
    ConfigCore::update_field(
        ConfigCoreContent::set_allow_notifications,
        allow_notifications,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;
    Ok(())
}

#[tauri::command]
pub async fn set_application_language(application_language: String) -> Result<(), String> {
    ConfigUI::update_field(
        ConfigUIContent::set_application_language,
        application_language,
    )
    .await
    .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn get_application_language() -> Result<String, InvokeError> {
    Ok(ConfigUI::content().await.application_language().clone())
}

#[tauri::command]
pub async fn set_auto_update(auto_update: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigCore::update_field(ConfigCoreContent::set_auto_update, auto_update)
        .await
        .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_auto_update took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn set_cpu_mining_enabled(enabled: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();
    let _unused =
        ConfigMining::update_field(ConfigMiningContent::set_cpu_mining_enabled, enabled).await;

    SystemTrayManager::send_event(SystemTrayEvents::CpuMiningState(enabled)).await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "set_cpu_mining_enabled took too long: {:?}",
            timer.elapsed()
        );
    }
    Ok(())
}

#[tauri::command]
pub async fn sign_ws_data(data: String) -> Result<SignWsDataResponse, String> {
    let key: ring::signature::Ed25519KeyPair = get_websocket_key().map_err(|e| {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "error ws key handling:{:?}",
            e.to_string()
        );
        "sign_ws_data: error ws key handling"
    })?;
    let pub_key = get_der_encode_pub_key(&key).map_err(|e| {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "error ws pub key handling:{:?}",
            e.to_string()
        );
        "sign_ws_data: error ws pub key handling"
    })?;

    let signature = key.sign(data.as_bytes());

    Ok(SignWsDataResponse {
        signature: BASE64_STANDARD.encode(signature.as_ref()),
        pub_key,
    })
}

#[tauri::command]
pub async fn set_display_mode(display_mode: &str) -> Result<(), InvokeError> {
    let timer = Instant::now();

    if let Some(display_mode) = DisplayMode::from_str(display_mode) {
        ConfigUI::update_field(ConfigUIContent::set_display_mode, display_mode)
            .await
            .map_err(InvokeError::from_anyhow)?;
    } else {
        return Err(InvokeError::from("Invalid display mode".to_string()));
    }

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_display_mode took too long: {:?}", timer.elapsed());
    }

    Ok(())
}
#[tauri::command]
pub async fn toggle_device_exclusion(device_index: u32, excluded: bool) -> Result<(), String> {
    // Device ids only mean something together with the miner that enumerated them, and the devices
    // the user is looking at are the ones the currently selected miner detected.
    let miner_type = GpuManager::read().await.selected_miner().clone();

    if excluded {
        info!(target: LOG_TARGET_APP_LOGIC, "Excluding {miner_type} device {device_index}");
        ConfigMining::update_field(
            ConfigMiningContent::enable_gpu_device_exclusion,
            (miner_type, device_index),
        )
        .await
        .map_err(|e| e.to_string())?;
    } else {
        info!(target: LOG_TARGET_APP_LOGIC, "Including {miner_type} device {device_index}");
        ConfigMining::update_field(
            ConfigMiningContent::disable_gpu_device_exclusion,
            (miner_type, device_index),
        )
        .await
        .map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Undoes a device list that the user emptied out to turn mining off, so re-enabling GPU mining
/// does not leave a miner that refuses to start. Scoped to every miner, because the one that was
/// emptied is not necessarily the one selected now.
#[tauri::command]
pub async fn include_devices_of_unusable_gpu_miners() -> Result<(), String> {
    ConfigMining::update_field(ConfigMiningContent::include_devices_of_unusable_miners, ())
        .await
        .map_err(|e| e.to_string())?;

    EventsEmitter::emit_update_gpu_devices_settings(
        ConfigMining::content()
            .await
            .gpu_devices_settings_by_miner()
            .clone(),
    )
    .await;

    Ok(())
}

#[tauri::command]
pub async fn set_gpu_mining_enabled(enabled: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();

    ConfigMining::update_field(ConfigMiningContent::set_has_user_chosen_gpu_mining, true)
        .await
        .map_err(InvokeError::from_anyhow)?;
    ConfigMining::update_field(ConfigMiningContent::set_gpu_mining_enabled, enabled)
        .await
        .map_err(InvokeError::from_anyhow)?;

    SystemTrayManager::send_event(SystemTrayEvents::GpuMiningState(enabled)).await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "set_gpu_mining_enabled took too long: {:?}",
            timer.elapsed()
        );
    }

    Ok(())
}

#[tauri::command]
pub async fn set_mine_on_app_start(mine_on_app_start: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigMining::update_field(
        ConfigMiningContent::set_mine_on_app_start,
        mine_on_app_start,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_mine_on_app_start took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn select_mining_mode(mode: String) -> Result<(), InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[select_mining_mode] called with mode: {mode:?}");

    ConfigMining::update_field(ConfigMiningContent::set_selected_mining_mode, mode.clone())
        .await
        .map_err(InvokeError::from_anyhow)?;

    if mode != "Eco" {
        ConfigMining::update_field(ConfigMiningContent::set_eco_alert_needed, false)
            .await
            .map_err(InvokeError::from_anyhow)?;
    }

    SystemTrayManager::send_event(SystemTrayEvents::MiningMode(MiningModeType::from(
        mode.clone(),
    )))
    .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "select_mining_mode took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn update_custom_mining_mode(
    custom_cpu_usage: u32,
    custom_gpu_usage: u32,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[update_custom_mining_mode] called with custom_cpu_usage: {custom_cpu_usage:?}, custom_gpu_usage: {custom_gpu_usage:?}");

    ConfigMining::update_field(
        ConfigMiningContent::update_custom_mode_cpu_usage,
        custom_cpu_usage,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    ConfigMining::update_field(
        ConfigMiningContent::update_custom_mode_gpu_usage,
        custom_gpu_usage,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "update_custom_mining_mode took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn set_monero_address(
    app_handle: tauri::AppHandle,
    monero_address: String,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    SetupManager::get_instance()
        .add_phases_to_restart_queue(vec![SetupPhase::CpuMining])
        .await;

    InternalWallet::set_external_monero_address(monero_address)
        .await
        .map_err(InvokeError::from_anyhow)?;

    tauri::async_runtime::spawn(async move {
        SetupManager::get_instance()
            .restart_phases_from_queue()
            .await;
    });
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_monero_address took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

fn canonicalise_monerod_node_url(input: &str) -> Result<String, anyhow::Error> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("monerod URL cannot be empty");
    }
    if trimmed.starts_with('-')
        || trimmed
            .chars()
            .any(|c| c == ',' || c.is_control() || c.is_whitespace())
    {
        anyhow::bail!("invalid characters in monerod URL");
    }
    let parsed = url::Url::parse(trimmed).map_err(|_| anyhow::anyhow!("invalid monerod URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        anyhow::bail!(
            "scheme {:?} is not supported; use http or https",
            parsed.scheme()
        );
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("userinfo (user:pass@) is not permitted");
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        anyhow::bail!("missing host");
    }
    if parsed.query().is_some() {
        anyhow::bail!("query strings are not permitted");
    }
    if parsed.fragment().is_some() {
        anyhow::bail!("fragments are not permitted");
    }
    let mut normalised = parsed.to_string();
    if parsed.path() == "/" && normalised.ends_with('/') {
        normalised.pop();
    }
    Ok(normalised)
}

#[tauri::command]
pub async fn set_monerod_config(
    app_handle: tauri::AppHandle,
    use_monero_fail: bool,
    monero_nodes: Vec<String>,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let mut validated_nodes = Vec::new();
    for raw in monero_nodes
        .iter()
        .map(|node| node.trim())
        .filter(|node| !node.is_empty())
    {
        let canonical = canonicalise_monerod_node_url(raw).map_err(InvokeError::from_anyhow)?;
        if !validated_nodes.contains(&canonical) {
            validated_nodes.push(canonical);
        }
    }
    if validated_nodes.is_empty() {
        validated_nodes = ConfigCoreContent::default().mmproxy_monero_nodes().clone();
    }

    info!(
        target: LOG_TARGET_APP_LOGIC,
        "[set_monerod_config] called with use_monero_fail: {use_monero_fail:?}, monero_nodes: {validated_nodes:?}"
    );
    ConfigCore::update_field_requires_restart(
        ConfigCoreContent::set_mmproxy_monero_nodes,
        validated_nodes,
        vec![SetupPhase::CpuMining],
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    ConfigCore::update_field_requires_restart(
        ConfigCoreContent::set_mmproxy_use_monero_failover,
        use_monero_fail,
        vec![SetupPhase::CpuMining],
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    SetupManager::get_instance()
        .restart_phases_from_queue()
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_monerod_config took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn set_show_experimental_settings(
    show_experimental_settings: bool,
) -> Result<(), InvokeError> {
    ConfigUI::update_field(
        ConfigUIContent::set_show_experimental_settings,
        show_experimental_settings,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    Ok(())
}

#[tauri::command]
pub async fn set_should_always_use_system_language(
    should_always_use_system_language: bool,
) -> Result<(), InvokeError> {
    ConfigUI::update_field(
        ConfigUIContent::set_should_always_use_system_language_and_resolve_language,
        (
            should_always_use_system_language,
            DEFAULT_SYSTEM_LOCALE_FALLBACK.to_string(),
        ),
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    Ok(())
}

#[tauri::command]
pub async fn set_should_auto_launch(should_auto_launch: bool) -> Result<(), InvokeError> {
    ConfigCore::update_field(
        ConfigCoreContent::set_should_auto_launch,
        should_auto_launch,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    AutoLauncher::current()
        .update_auto_launcher(should_auto_launch)
        .await
        .map_err(InvokeError::from_anyhow)?;

    Ok(())
}

#[tauri::command]
pub async fn set_show_window_on_startup(show_window_on_startup: bool) -> Result<(), InvokeError> {
    ConfigCore::update_field(
        ConfigCoreContent::set_show_window_on_startup,
        show_window_on_startup,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    Ok(())
}

#[tauri::command]
pub async fn set_tor_config(
    config: TorConfig,
    _window: tauri::Window,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<TorConfig, String> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[set_tor_config] called with config: {config:?}");
    let tor_config = state
        .tor_manager
        .set_tor_config(config)
        .await
        .map_err(|e| e.to_string())?;

    SetupManager::get_instance()
        .restart_phases(vec![SetupPhase::Node, SetupPhase::Wallet])
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_tor_config took too long: {:?}", timer.elapsed());
    }
    Ok(tor_config)
}

#[tauri::command]
pub async fn set_use_tor(use_tor: bool, app_handle: tauri::AppHandle) -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigCore::update_field_requires_restart(
        ConfigCoreContent::set_use_tor,
        use_tor,
        vec![SetupPhase::Node, SetupPhase::Wallet],
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    SetupManager::get_instance()
        .restart_phases_from_queue()
        .await;

    let config_dir = app_handle
        .path()
        .app_config_dir()
        .expect("Could not get config dir");

    //TODO: Do we still need this?
    if config_dir.exists() {
        let tcp_tor_toggled_file = config_dir.join("tcp_tor_toggled");
        File::create(tcp_tor_toggled_file).map_err(|e| e.to_string())?;
    }

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_use_tor took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn set_l2_side_by_side(enabled: bool) -> Result<(), InvokeError> {
    ConfigUI::update_field(ConfigUIContent::set_l2_side_by_side, enabled)
        .await
        .map_err(InvokeError::from_anyhow)
}

#[tauri::command]
pub async fn set_visual_mode(enabled: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigUI::update_field(ConfigUIContent::set_visual_mode, enabled)
        .await
        .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC,
            "set_visual_mode took too long: {:?}",
            timer.elapsed()
        );
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
#[tauri::command]
pub async fn set_airdrop_tokens(airdrop_tokens: Option<AirdropTokens>) -> Result<(), InvokeError> {
    let old_id = ConfigCore::content()
        .await
        .airdrop_tokens()
        .clone()
        .and_then(|tokens| {
            airdrop::decode_jwt_claims_without_exp(&tokens.token).map(|claim| claim.id)
        });
    let new_id = airdrop_tokens.clone().and_then(|tokens| {
        airdrop::decode_jwt_claims_without_exp(&tokens.token).map(|claim| claim.id)
    });

    let user_id_changed = old_id != new_id;

    ConfigCore::update_field(ConfigCoreContent::set_airdrop_tokens, airdrop_tokens)
        .await
        .map_err(InvokeError::from_anyhow)?;

    info!(target: LOG_TARGET_APP_LOGIC, "New Airdrop tokens saved, user id changed:{user_id_changed:?}");
    if user_id_changed {
        // If the user id changed, we need to restart the cpu mining phases to ensure that the new telemetry_id ( unique_string value )is used
        tauri::async_runtime::spawn(async move {
            SetupManager::get_instance()
                .restart_phases(vec![SetupPhase::CpuMining])
                .await;
        });
    }
    Ok(())
}

#[tauri::command]
pub async fn start_cpu_mining() -> Result<(), String> {
    let timer = Instant::now();

    CpuManager::write()
        .await
        .start_mining()
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "start_cpu_mining took too long: {:?}", timer.elapsed());
    }
    Ok(())
}
#[allow(clippy::too_many_lines)]
#[tauri::command]
pub async fn start_gpu_mining() -> Result<(), String> {
    let timer = Instant::now();

    GpuManager::write()
        .await
        .start_mining()
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "start_gpu_mining took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn stop_cpu_mining() -> Result<(), String> {
    let timer = Instant::now();

    CpuManager::write()
        .await
        .stop_mining()
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "stop_cpu_mining took too long: {:?}", timer.elapsed());
    }

    Ok(())
}
#[tauri::command]
pub async fn stop_gpu_mining() -> Result<(), String> {
    let timer = Instant::now();

    GpuManager::write()
        .await
        .stop_mining()
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "stop_cpu_mining took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn switch_gpu_miner(gpu_miner_type: GpuMinerType) -> Result<(), String> {
    let timer = Instant::now();

    GpuManager::write()
        .await
        .select_miner_by_user(gpu_miner_type)
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "switch_gpu_miner took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn toggle_cpu_pool_mining(enabled: bool) -> Result<(), String> {
    let timer = Instant::now();

    if enabled {
        SetupManager::get_instance()
            .turn_on_cpu_pool_feature()
            .await
            .map_err(|e| e.to_string())?;
    } else {
        SetupManager::get_instance()
            .turn_off_cpu_pool_feature()
            .await
            .map_err(|e| e.to_string())?;
    }

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "toggle_cpu_pool_mining took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn toggle_gpu_pool_mining(enabled: bool) -> Result<(), String> {
    let timer = Instant::now();

    // Disabling the pool switches GPU mining to a direct node connection, which only
    // works when an available miner advertises solo mining. Refuse up front rather than
    // leaving GPU mining unable to start. The read guard is bound to a local so it is
    // not held across the awaits below.
    if !enabled {
        let is_solo_mining_supported = GpuManager::read().await.is_solo_mining_supported();
        if !is_solo_mining_supported {
            return Err(
                "Cannot disable GPU pool mining: no available GPU miner supports solo mining"
                    .to_string(),
            );
        }
    }

    if enabled {
        SetupManager::get_instance()
            .turn_on_gpu_pool_feature()
            .await
            .map_err(|e| e.to_string())?;
    } else {
        SetupManager::get_instance()
            .turn_off_gpu_pool_feature()
            .await
            .map_err(|e| e.to_string())?;
    }

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "toggle_gpu_pool_mining took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn set_pre_release(
    app: tauri::AppHandle,
    pre_release: bool,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigCore::update_field(ConfigCoreContent::set_pre_release, pre_release)
        .await
        .map_err(InvokeError::from_anyhow)?;

    state
        .updates_manager
        .try_update(app.clone(), true, !pre_release, Duration::from_secs(30))
        .await
        .map_err(|e| e.to_string())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_pre_release took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn proceed_with_update(
    app: tauri::AppHandle,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<(), String> {
    let timer = Instant::now();
    state
        .updates_manager
        .proceed_with_update(app.clone())
        .await
        .map_err(|e| e.to_string())?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "proceed_with_update took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn start_mining_status(state: tauri::State<'_, UniverseAppState>) -> Result<(), String> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "start_mining_status called");
    state
        .mining_status_manager
        .write()
        .await
        .start_polling()
        .await
        .map_err(|e| e.to_string())?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "start_mining_status_sending took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn stop_mining_status(state: tauri::State<'_, UniverseAppState>) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "stop_mining_status called");
    let timer = Instant::now();
    state
        .mining_status_manager
        .write()
        .await
        .stop_polling()
        .await;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "stop_mining_status_sending took too long: {:?}", timer.elapsed());
    }
    Ok(())
}
#[tauri::command]
pub async fn websocket_get_status(
    _: tauri::AppHandle,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<String, String> {
    let status = state.websocket_manager_status_rx.borrow().clone();
    Ok(format!("{status:?}"))
}

#[tauri::command]
pub async fn reconnect() -> Result<(), String> {
    EventsEmitter::emit_connection_status_changed(ConnectionStatusPayload::InProgress).await;
    let setup_manager = SetupManager::get_instance();
    setup_manager.restart_phases(SetupPhase::all()).await;
    Ok(())
}

/// Spend funds. Reachable from anything that can call `invoke` — the in-app send UI,
/// the tapplet bridge, the dev console — so the user-consent gate has to live here in
/// the backend rather than in the calling UI.
///
/// The gate is `wallet::send_gate::gated_send`, shared with the MCP `send_transaction`
/// tool:
/// * With a PIN configured, the PIN is requested and validated further down the stack
///   (`MinotariWalletManager::send_one_sided_transaction` -> `InternalWallet::get_key_manager`
///   -> `InternalWallet::get_tari_seed_with_prompt`), before any UTXO is locked. The prompt
///   carries the amount and destination. A wrong or cancelled PIN aborts the send with
///   nothing locked or broadcast.
/// * With no PIN configured there is nothing secret to ask for, so the gate emits a
///   backend-driven confirmation dialog (amount + destination + payment id, 120s timeout)
///   that the user must approve.
#[tauri::command]
pub async fn send_one_sided_to_stealth_address(
    amount: String,
    destination: String,
    payment_id: Option<String>,
) -> Result<SendReceipt, String> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[send_one_sided_to_stealth_address] called");
    let receipt = gated_send(GatedSendRequest {
        origin: SendOrigin::App,
        request_id: SendOrigin::App.new_request_id(),
        amount,
        destination,
        payment_id,
    })
    .await
    .map_err(|e| e.to_command_error())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "send_one_sided_to_stealth_address took too long: {:?}", timer.elapsed());
    }
    Ok(receipt)
}

/// [`send_one_sided_to_stealth_address`] for the tapplet signer only, so the send gate
/// rate-limits it and the PIN prompt shows the bridge tapplet asked for it.
#[tauri::command]
pub async fn send_one_sided_from_tapplet(
    amount: String,
    destination: String,
    payment_id: Option<String>,
) -> Result<SendReceipt, String> {
    gated_send(GatedSendRequest {
        origin: SendOrigin::Tapplet,
        request_id: SendOrigin::Tapplet.new_request_id(),
        amount,
        destination,
        payment_id,
    })
    .await
    .map_err(|e| e.to_command_error())
}

/// The payment id an L1 send will carry: the address's embedded id when it has one,
/// otherwise the caller's Message. The in-app review screen asks for this before the
/// send, which is when the PIN prompt or the confirmation dialog shows the same value.
#[tauri::command]
pub async fn effective_l1_payment_id(
    destination: String,
    payment_id: Option<String>,
) -> Result<EffectivePaymentId, String> {
    resolve_effective_payment_id(&destination, payment_id.as_deref()).map_err(|e| e.to_string())
}

/// Estimate the L1 network fee (in µT) for a one-sided send before the user approves it.
#[tauri::command]
pub async fn estimate_l1_send_fee(
    destination: String,
    amount: String,
    payment_id: Option<String>,
) -> Result<u64, String> {
    let amount_u64 = crate::wallet::send_gate::parse_amount(&amount).map_err(|e| e.to_string())?;
    MinotariWalletManager::estimate_one_sided_fee(&destination, amount_u64, payment_id)
        .await
        .map_err(|e| e.to_string())
}

/// Burn funds for L2. Refused without a PIN; with one, the PIN prompt is the gate.
#[tauri::command]
pub async fn burn_to_l2(
    amount: String,
    claim_public_key: String,
    payment_id: Option<String>,
) -> Result<BurnReceipt, String> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[burn_to_l2] called");
    let receipt = gated_burn(GatedBurnRequest {
        request_id: SendOrigin::App.new_request_id(),
        amount,
        claim_public_key,
        payment_id,
    })
    .await
    .map_err(|e| e.to_command_error())?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "burn_to_l2 took too long: {:?}", timer.elapsed());
    }
    Ok(receipt)
}

/// The sends and burns the node keeps refusing, which the user may abandon.
#[tauri::command]
pub async fn get_stalled_transactions() -> Result<Vec<StalledTransaction>, InvokeError> {
    MinotariWalletManager::stalled_transactions()
        .await
        .map_err(|e| InvokeError::from(e.to_string()))
}

/// Give up a stalled send or burn and release its inputs, behind the send gates.
#[tauri::command]
pub async fn abandon_stalled_transaction(
    tx_id: String,
    accept_unreconcilable: bool,
) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[abandon_stalled_transaction] called with args: (tx_id: {tx_id:?}, accept_unreconcilable: {accept_unreconcilable})");
    gated_abandon(
        SendOrigin::App.new_request_id(),
        tx_id,
        accept_unreconcilable,
    )
    .await
    .map_err(|e| e.to_command_error())
}

/// Turn the L2 wallet on. Refused without a PIN; the PIN prompt unlocks the L1 seed the
/// L2 wallet is restored from.
#[tauri::command]
pub async fn enable_l2_wallet(app_handle: tauri::AppHandle) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[enable_l2_wallet] called");
    OotleWalletManager::enable(&app_handle)
        .await
        .map_err(|e| e.to_string())
}

/// Open the locked L2 wallet. Unlocking and enabling are the same step, behind the PIN
/// prompt: the store opens with the PIN, and one that was never enabled gets the L1 seed.
#[tauri::command]
pub async fn unlock_l2_wallet(app_handle: tauri::AppHandle) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[unlock_l2_wallet] called");
    OotleWalletManager::enable(&app_handle)
        .await
        .map_err(|e| e.to_string())
}

/// Create the wallet PIN and turn the L2 wallet on with it, for a wallet that has no PIN
/// yet. One PIN entry covers both.
#[tauri::command]
pub async fn l2_create_pin_and_enable(app_handle: tauri::AppHandle) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_create_pin_and_enable] called");
    OotleWalletManager::create_pin_and_enable(&app_handle)
        .await
        .map_err(|e| e.to_string())
}

/// Send XTR on L2 from one of the wallet's accounts. Refused without a PIN; with one,
/// the PIN prompt is the gate. Returns the L2 transaction id.
#[tauri::command]
pub async fn l2_send(
    app_handle: tauri::AppHandle,
    account: String,
    destination: String,
    amount: String,
) -> Result<String, String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_send] called");
    gated_l2_send(GatedL2SendRequest {
        origin: SendOrigin::App,
        app_handle,
        request_id: SendOrigin::App.new_request_id(),
        amount,
        destination,
        account,
        pay_ref: None,
    })
    .await
    .map_err(|e| e.to_string())
}

/// [`l2_send`] for the tapplet signer only, so the send gate and the PIN prompt show the
/// bridge tapplet asked for it. The in-app UI never calls this.
#[tauri::command]
pub async fn l2_send_from_tapplet(
    app_handle: tauri::AppHandle,
    account: String,
    destination: String,
    amount: String,
    pay_ref: String,
) -> Result<String, String> {
    gated_l2_send(GatedL2SendRequest {
        origin: SendOrigin::Tapplet,
        app_handle,
        request_id: SendOrigin::Tapplet.new_request_id(),
        amount,
        destination,
        account,
        pay_ref: Some(pay_ref),
    })
    .await
    .map_err(|e| e.to_string())
}

/// Move XTR from an L2 account's revealed balance to its confidential one. Refused without
/// a PIN; with one, the PIN prompt is the gate. Returns the L2 transaction id.
#[tauri::command]
pub async fn l2_shield(
    app_handle: tauri::AppHandle,
    account: String,
    amount: String,
) -> Result<String, String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_shield] called");
    l2_convert(app_handle, account, amount, Conversion::Shield).await
}

/// Move XTR from an L2 account's confidential balance to its revealed one. Refused without
/// a PIN; with one, the PIN prompt is the gate. Returns the L2 transaction id.
#[tauri::command]
pub async fn l2_unshield(
    app_handle: tauri::AppHandle,
    account: String,
    amount: String,
) -> Result<String, String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_unshield] called");
    l2_convert(app_handle, account, amount, Conversion::Unshield).await
}

async fn l2_convert(
    app_handle: tauri::AppHandle,
    account: String,
    amount: String,
    conversion: Conversion,
) -> Result<String, String> {
    gated_l2_convert(GatedL2ConvertRequest {
        app_handle,
        request_id: SendOrigin::App.new_request_id(),
        conversion,
        amount,
        account,
    })
    .await
    .map_err(|e| e.to_string())
}

/// The most an L2 account can shield or unshield once the fee is paid, in micro XTR, for
/// the Max button. Signs nothing.
#[tauri::command]
pub async fn l2_max_conversion(account: String, conversion: Conversion) -> Result<u64, String> {
    max_l2_conversion(account, conversion)
        .await
        .map_err(|e| e.to_string())
}

/// Checks an L2 address before the send form lets the user review it.
#[tauri::command]
pub fn l2_validate_address(address: String) -> Result<(), String> {
    OotleWalletManager::parse_address(&address)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Point the L2 wallet at another set of indexers, or back at the network default when
/// `urls` has no non-blank entry. Applies to the running wallet straight away. Returns the
/// URLs now in use, which are empty off networks with a default when the override is
/// cleared.
#[tauri::command]
pub async fn set_ootle_indexer_urls(urls: Vec<String>) -> Result<Vec<String>, String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[set_ootle_indexer_urls] called");
    let custom = custom_ootle_indexer_urls(&urls)?;
    check_ootle_indexers_network(&custom, Network::get_current_or_user_setting_or_default())
        .await
        .map_err(|e| e.to_string())?;
    ConfigCore::update_field(ConfigCoreContent::set_ootle_indexer_urls, custom)
        .await
        .map_err(|e| e.to_string())?;
    let resolved = ConfigCore::content().await.ootle_indexer_urls();
    if !resolved.is_empty() {
        OotleWalletManager::set_indexer_urls(resolved.clone()).await;
    }
    Ok(resolved.into_iter().map(String::from).collect())
}

/// Canonicalises the non-blank `urls`, rejecting any that canonicalise to one already
/// listed so the user hears about it instead of the entry silently vanishing.
fn custom_ootle_indexer_urls(urls: &[String]) -> Result<Vec<url::Url>, String> {
    let mut custom: Vec<url::Url> = Vec::new();
    for url in urls
        .iter()
        .map(|url| url.trim())
        .filter(|url| !url.is_empty())
    {
        let indexer = canonicalise_ootle_indexer_url(url).map_err(|e| e.to_string())?;
        if custom.contains(&indexer) {
            return Err(format!("{indexer} is already in the list"));
        }
        custom.push(indexer);
    }
    Ok(custom)
}

/// Everything the L2 panel shows: accounts, XTR balances and history.
#[tauri::command]
pub async fn l2_get_state() -> Result<L2WalletState, String> {
    OotleWalletManager::state().await.map_err(|e| e.to_string())
}

/// Hex public key of L2 account key index 0, the default claim key for a burn before the
/// default account exists. Derived locally from the started wallet.
#[tauri::command]
pub async fn l2_default_claim_public_key() -> Result<String, String> {
    OotleWalletManager::default_claim_public_key()
        .await
        .map_err(|e| e.to_string())
}

/// The L2 seed words, behind the PIN prompt.
#[tauri::command]
pub async fn l2_get_seed_words(app_handle: tauri::AppHandle) -> Result<Vec<String>, String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_get_seed_words] called");
    OotleWalletManager::seed_words(&app_handle)
        .await
        .map_err(|e| e.to_string())
}

/// Replace the L2 wallet with one restored from seed words used for L2 only, behind the
/// PIN prompt. The L1 wallet is not touched.
#[tauri::command]
pub async fn l2_import_seed_words(
    app_handle: tauri::AppHandle,
    seed_words: Vec<String>,
) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_import_seed_words] called");
    OotleWalletManager::import_seed_words(&app_handle, seed_words)
        .await
        .map_err(|e| e.to_string())
}

/// Put the L2 wallet back on the L1 seed after an import, behind the PIN prompt.
#[tauri::command]
pub async fn l2_use_l1_seed(app_handle: tauri::AppHandle) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_use_l1_seed] called");
    OotleWalletManager::use_l1_seed(&app_handle)
        .await
        .map_err(|e| e.to_string())
}

/// Burns to L2 from this wallet, pending, claimable or claimed.
#[tauri::command]
pub async fn l2_claimable_burns() -> Result<Vec<L2Burn>, String> {
    OotleWalletManager::burns().await.map_err(|e| e.to_string())
}

/// Copy a mined burn's claim proof to a location chosen in the save dialog.
#[tauri::command]
pub fn save_burn_proof(proof_file: String, destination: String) -> Result<(), String> {
    OotleWalletManager::save_burn_proof(&proof_file, std::path::Path::new(&destination))
        .map_err(|e| e.to_string())
}

/// Claim a burn on L2 by its commitment. Refused without a PIN; with one, the PIN
/// prompt is the gate. Returns the L2 transaction id.
#[tauri::command]
pub async fn l2_claim_burn(
    app_handle: tauri::AppHandle,
    commitment: String,
) -> Result<String, String> {
    // The commitment identifies the burn being claimed, so it stays out of the log.
    info!(target: LOG_TARGET_APP_LOGIC, "[l2_claim_burn] called");
    gated_l2_claim(app_handle, SendOrigin::App.new_request_id(), commitment)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn verify_address_for_send(
    address: String,
    sending_method: Option<TariAddressFeatures>,
) -> Result<(), String> {
    let sending_method = sending_method.unwrap_or(TariAddressFeatures::ONE_SIDED);

    verify_send(address, sending_method)
}

#[tauri::command]
pub async fn validate_minotari_amount(amount: String) -> Result<(), InvokeError> {
    let t_amount = Minotari::from_str(&amount).map_err(|e| e.to_string())?;
    let m_amount = MicroMinotari::from(t_amount);

    let available_balance = BalanceTracker::current()
        .get_account_balance()
        .await
        .available;

    // `m_amount` is a v5.4.0-rc.1 MicroMinotari while `available_balance` comes from
    // the minotari wallet (tari 5.3.1); compare by raw micro-Tari value.
    match m_amount.as_u64().cmp(&available_balance.as_u64()) {
        std::cmp::Ordering::Less => Ok(()),
        _ => Err(InvokeError::from("Insufficient balance".to_string())),
    }
}

/// The largest amount, in µT, a send to `address` with `payment_id` can carry once it
/// pays its fee and keeps the change output every send must have.
#[tauri::command]
pub async fn get_max_sendable_amount(
    address: String,
    payment_id: Option<String>,
) -> Result<u64, InvokeError> {
    MinotariWalletManager::max_sendable_amount(&address, payment_id)
        .await
        .map_err(|e| InvokeError::from(e.to_string()))
}

#[tauri::command]
pub async fn trigger_phases_restart() -> Result<(), InvokeError> {
    SetupManager::get_instance()
        .restart_phases_from_queue()
        .await;

    Ok(())
}

#[tauri::command]
pub async fn restart_phases(phases: Vec<SetupPhase>) -> Result<(), InvokeError> {
    SetupManager::get_instance().restart_phases(phases).await;

    Ok(())
}

#[tauri::command]
pub async fn set_node_type(
    mut node_type: NodeType,
    state: tauri::State<'_, UniverseAppState>,
    app_handle: tauri::AppHandle,
) -> Result<(), InvokeError> {
    // map LocalAfterRemote or unknown value to Local
    if node_type != NodeType::Local
        && node_type != NodeType::RemoteUntilLocal
        && node_type != NodeType::Remote
    {
        node_type = NodeType::Local;
    }

    let network = Network::get_current_or_user_setting_or_default();
    node_type = node_type.for_network(network);
    let prev_node_type = state.node_manager.get_node_type().await;
    info!(target: LOG_TARGET_APP_LOGIC, "[set_node_type] from {prev_node_type:?} to: {node_type:?}");

    let is_current_local = matches!(prev_node_type, NodeType::Local | NodeType::LocalAfterRemote);
    if is_current_local && node_type != NodeType::Remote {
        info!(target: LOG_TARGET_APP_LOGIC, "[set_node_type] Local node is already running, no restart needed for node_type: {node_type:?}");
        ConfigCore::update_field(ConfigCoreContent::set_node_type, node_type.clone())
            .await
            .map_err(InvokeError::from_anyhow)?;

        if node_type == NodeType::RemoteUntilLocal {
            info!(target: LOG_TARGET_APP_LOGIC, "[set_node_type] Converting RemoteUntilLocal to LocalAfterRemote since local node is running");
            node_type = NodeType::LocalAfterRemote
        }
    } else {
        info!(target: LOG_TARGET_APP_LOGIC, "[set_node_type] Restarting required phases for node_type: {node_type:?}");
        ConfigCore::update_field_requires_restart(
            ConfigCoreContent::set_node_type,
            node_type.clone(),
            vec![SetupPhase::Node, SetupPhase::Wallet, SetupPhase::CpuMining],
        )
        .await
        .map_err(InvokeError::from_anyhow)?;
    }

    state.node_manager.set_node_type(node_type.clone()).await;
    EventsManager::handle_node_type_update(&app_handle).await;

    SetupManager::get_instance()
        .restart_phases_from_queue()
        .await;

    Ok(())
}

/// Parse and canonicalise a remote base node gRPC address.
///
/// On success returns the canonical `{scheme}://{host}:{port}` form that
/// `RemoteNodeAdapter::set_grpc_address` can safely split on `:`. The
/// function deliberately rejects a superset of what a raw `url::Url::parse`
/// would accept:
///
/// - Scheme must be `http` or `https` (case-insensitive; normalised to
///   lowercase in the returned string).
/// - A port is **required** — the adapter panics on `parts[2]` when the
///   address has no explicit port, so we refuse to persist one without.
/// - Host must be present.
/// - Path, query, fragment, username and password are all rejected to
///   keep the persisted value a bare gRPC endpoint (no `/v1`, no
///   `user:pass@`, no `?x=y`).
/// - IPv6 literals are rejected. `RemoteNodeAdapter::set_grpc_address`
///   splits on `:` to recover the port, which is unrecoverably ambiguous
///   for `https://[::1]:443`. Hostnames and IPv4 literals are fine.
fn canonicalise_remote_base_node_address(input: &str) -> Result<String, anyhow::Error> {
    // Error messages here are surfaced directly to the user as the `{{reason}}`
    // interpolated into the `custom-remote-node-address-error` i18n string, so
    // they are kept short, reason-only (no input echo), and sentence-cased for
    // inline display. The input is already logged upstream in
    // `set_remote_base_node_address` for debugging.
    let parsed = url::Url::parse(input).map_err(|e| anyhow::anyhow!("{e}"))?;

    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        anyhow::bail!("scheme {scheme:?} is not supported; use http or https");
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("userinfo (user:pass@) is not permitted");
    }

    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing host"))?;

    if matches!(parsed.host(), Some(url::Host::Ipv6(_))) {
        anyhow::bail!("IPv6 literals are not supported; use a hostname or IPv4 address");
    }

    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| anyhow::anyhow!("an explicit port is required (e.g. :443)"))?;

    // `url` normalises an empty path to "/" — treat that the same as no path
    // for the purpose of rejection, but reject anything longer.
    if !matches!(parsed.path(), "" | "/") {
        anyhow::bail!("path segments are not permitted");
    }
    if parsed.query().is_some() {
        anyhow::bail!("query strings are not permitted");
    }
    if parsed.fragment().is_some() {
        anyhow::bail!("fragments are not permitted");
    }

    Ok(format!("{scheme}://{host}:{port}"))
}

/// Validate a candidate remote base node address without persisting it.
///
/// Returns the canonical form the backend would actually store when
/// `set_remote_base_node_address` is called with the same input. The UI
/// calls this from the input's blur handler so errors appear inline and
/// the submitted value matches exactly what the backend will accept.
///
/// Empty (or whitespace-only) input resolves to the network-appropriate
/// default, matching the documented "clear to reset" UX.
#[tauri::command]
pub fn validate_remote_base_node_address(address: String) -> Result<String, InvokeError> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Ok(ConfigCoreContent::default()
            .remote_base_node_address()
            .clone());
    }
    canonicalise_remote_base_node_address(trimmed).map_err(|e| {
        info!(target: LOG_TARGET_APP_LOGIC, "[validate_remote_base_node_address] rejected {address:?}: {e}");
        InvokeError::from_anyhow(e)
    })
}

#[tauri::command]
pub async fn set_remote_base_node_address(address: String) -> Result<String, InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[set_remote_base_node_address] called with address: {address:?}");

    // The PR description promises "Clear the field — reverts to default
    // remote node address". An empty string however is not a valid gRPC
    // endpoint: persisting it would make the node phase fail to dial on
    // the next restart and leave the user stuck until they manually
    // re-enter an address. Substituting the network-appropriate default
    // from `ConfigCoreContent::default()` preserves the documented
    // "clear to reset" UX without storing a known-broken value.
    //
    // For non-empty input we run the shared canonicaliser, which parses
    // with `url::Url`, requires a port, rejects path/query/fragment/
    // userinfo and lower-cases the scheme. The canonical `scheme://host:port`
    // string is what gets persisted — not the raw user input — so
    // `RemoteNodeAdapter::set_grpc_address` always sees a well-formed
    // value that its split-by-colon logic can handle.
    //
    // The resolved value is returned to the caller so the frontend store
    // can mirror the backend without a second round trip: on an empty
    // input the store needs to end up holding the default address, not
    // the empty string the user typed.
    let trimmed_address = address.trim();
    let resolved = if trimmed_address.is_empty() {
        ConfigCoreContent::default()
            .remote_base_node_address()
            .clone()
    } else {
        canonicalise_remote_base_node_address(trimmed_address).map_err(InvokeError::from_anyhow)?
    };

    ConfigCore::update_field_requires_restart(
        ConfigCoreContent::set_remote_base_node_address,
        resolved.clone(),
        vec![SetupPhase::Node, SetupPhase::Wallet, SetupPhase::CpuMining],
    )
    .await
    .map_err(InvokeError::from_anyhow)?;

    SetupManager::get_instance()
        .restart_phases_from_queue()
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_remote_base_node_address took too long: {:?}", timer.elapsed());
    }

    Ok(resolved)
}

fn canonicalise_stratum_pool_url(input: &str) -> Result<String, anyhow::Error> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        anyhow::bail!("pool address cannot be empty");
    }
    if trimmed.starts_with('-')
        || trimmed
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        anyhow::bail!("invalid characters in pool address");
    }
    let bare = if trimmed.len() >= "stratum+tcp://".len()
        && trimmed[.."stratum+tcp://".len()].eq_ignore_ascii_case("stratum+tcp://")
    {
        &trimmed["stratum+tcp://".len()..]
    } else if trimmed.contains("://") {
        anyhow::bail!("unsupported pool URL scheme; expected host:port");
    } else {
        trimmed
    };
    if bare.starts_with('-') || bare.is_empty() {
        anyhow::bail!("invalid pool address; expected host:port");
    }
    let parsed = url::Url::parse(&format!("http://{bare}"))
        .map_err(|_| anyhow::anyhow!("invalid pool address; expected host:port"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        anyhow::bail!("userinfo (user:pass@) is not permitted");
    }
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing pool host"))?;
    let port = parsed
        .port()
        .ok_or_else(|| anyhow::anyhow!("an explicit port is required (e.g. :3333)"))?;
    if !matches!(parsed.path(), "" | "/") {
        anyhow::bail!("path segments are not permitted in pool address");
    }
    if parsed.query().is_some() {
        anyhow::bail!("query strings are not permitted in pool address");
    }
    if parsed.fragment().is_some() {
        anyhow::bail!("fragments are not permitted in pool address");
    }
    Ok(format!("{host}:{port}"))
}

fn sanitise_pool_config<T: Clone>(
    updated_config: BasePoolData<T>,
    defaults: BasePoolData<T>,
) -> Result<BasePoolData<T>, anyhow::Error> {
    let pool_url = canonicalise_stratum_pool_url(&updated_config.pool_url)?;
    Ok(BasePoolData {
        pool_name: defaults.pool_name,
        pool_url,
        stats_url: defaults.stats_url,
        pool_type: defaults.pool_type,
        pool_origin: defaults.pool_origin,
    })
}

#[tauri::command]
pub async fn change_cpu_pool(
    app_handle: tauri::AppHandle,
    cpu_pool: String,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[change_cpu_pool] called with cpu_pool: {cpu_pool:?}");

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let parsed_pool = CpuPool::from_string(&cpu_pool).map_err(InvokeError::from_anyhow)?;

    ConfigPools::update_field(ConfigPoolsContent::set_current_cpu_pool, parsed_pool)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let cpu_pool_content = ConfigPools::content().await.current_cpu_pool();

    CpuPoolManager::handle_new_selected_pool(cpu_pool_content).await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "change_cpu_pool took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn change_gpu_pool(
    app_handle: tauri::AppHandle,
    gpu_pool: String,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[change_gpu_pool] called with gpu_pool: {gpu_pool:?}");

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let parsed_pool = GpuPool::from_string(&gpu_pool).map_err(InvokeError::from_anyhow)?;

    ConfigPools::update_field(ConfigPoolsContent::set_current_gpu_pool, parsed_pool)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let gpu_pool_content = ConfigPools::content().await.current_gpu_pool();

    GpuPoolManager::handle_new_selected_pool(gpu_pool_content).await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "change_gpu_pool took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn update_selected_gpu_pool_config(
    app_handle: tauri::AppHandle,
    updated_config: BasePoolData<GpuPool>,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let current_pool = ConfigPools::content().await.current_gpu_pool().pool_type;
    let sanitised = sanitise_pool_config(updated_config, current_pool.default_content())
        .map_err(InvokeError::from_anyhow)?;
    info!(target: LOG_TARGET_APP_LOGIC, "[update_selected_gpu_pool_config] called with updated_config: {sanitised:?}");

    ConfigPools::update_field(ConfigPoolsContent::update_current_gpu_config, sanitised)
        .await
        .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "update_selected_gpu_pool_config took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn update_selected_cpu_pool_config(
    app_handle: tauri::AppHandle,
    updated_config: BasePoolData<CpuPool>,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let current_pool = ConfigPools::content().await.current_cpu_pool().pool_type;
    let sanitised = sanitise_pool_config(updated_config, current_pool.default_content())
        .map_err(InvokeError::from_anyhow)?;
    info!(target: LOG_TARGET_APP_LOGIC, "[update_selected_cpu_pool_config] called with updated_config: {sanitised:?}");

    ConfigPools::update_field(ConfigPoolsContent::update_current_cpu_config, sanitised)
        .await
        .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "update_selected_cpu_pool_config took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn reset_gpu_pool_config(
    app_handle: tauri::AppHandle,
    gpu_pool_type: String,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[reset_pool_gpu_pool_config] called with gpu_pool_name: {gpu_pool_type:?}");

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let gpu_pool = GpuPool::from_string(&gpu_pool_type).map_err(InvokeError::from_anyhow)?;

    ConfigPools::update_field(
        ConfigPoolsContent::update_current_gpu_config,
        gpu_pool.default_content(),
    )
    .await
    .map_err(InvokeError::from_anyhow)?;
    EventsEmitter::emit_pools_config_loaded(&ConfigPools::content().await.clone()).await;
    GpuPoolManager::handle_new_selected_pool(gpu_pool.default_content()).await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "reset_pool_gpu_pool_config took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn reset_cpu_pool_config(
    app_handle: tauri::AppHandle,
    cpu_pool_type: String,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    info!(target: LOG_TARGET_APP_LOGIC, "[reset_pool_cpu_pool_config] called with cpu_pool_name: {cpu_pool_type:?}");

    // Validate PIN if pin locked, before any side effect
    let _unused = PinManager::get_validated_pin_if_defined(&app_handle, None)
        .await
        .map_err(InvokeError::from_anyhow)?;

    let cpu_pool = CpuPool::from_string(&cpu_pool_type).map_err(InvokeError::from_anyhow)?;

    ConfigPools::update_field(
        ConfigPoolsContent::update_current_cpu_config,
        cpu_pool.default_content(),
    )
    .await
    .map_err(InvokeError::from_anyhow)?;
    EventsEmitter::emit_pools_config_loaded(&ConfigPools::content().await.clone()).await;
    CpuPoolManager::handle_new_selected_pool(cpu_pool.default_content()).await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "reset_pool_cpu_pool_config took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn create_pin(app_handle: tauri::AppHandle) -> Result<(), String> {
    InternalWallet::create_pin(&app_handle)
        .await
        .map_err(|e| e.to_string())?;
    info!(target: LOG_TARGET_APP_LOGIC, "PIN created successfully");

    EventsEmitter::emit_pin_locked(true).await;

    Ok(())
}

#[tauri::command]
pub async fn set_seed_backed_up() -> Result<(), String> {
    ConfigWallet::update_field(ConfigWalletContent::set_seed_backed_up, true)
        .await
        .map_err(|e| e.to_string())?;

    EventsEmitter::emit_seed_backed_up(true).await;

    Ok(())
}

/*
 ********** TAPPLETS SECTION **********
 */

#[tauri::command]
pub async fn launch_builtin_tapplet() -> Result<ActiveTapplet, String> {
    let binaries_resolver = BinaryResolver::current();

    let tapp_dest_dir = binaries_resolver
        .get_binary_path(Binaries::BridgeTapplet)
        .await
        .map_err(|e| e.to_string())?;

    let handle_start =
        tauri::async_runtime::spawn(async move { start_tapplet(tapp_dest_dir).await });

    let (addr, _cancel_token) = match handle_start.await {
        Ok(result) => result.map_err(|e| e.to_string())?,
        Err(e) => {
            error!(target: LOG_TARGET_APP_LOGIC, "❌ Error handling tapplet start: {e:?}");
            return Err(e.to_string());
        }
    };

    Ok(ActiveTapplet {
        tapplet_id: 0,
        display_name: "Bridge-wXTM".to_string(),
        source: format!("http://{addr}"),
        version: "1.0.0".to_string(),
    })
}

#[tauri::command]
pub async fn get_bridge_envs() -> Result<(String, String), String> {
    let walletconnect_id = option_env!("BRIDGE_WALLET_CONNECT_PROJECT_ID")
        .unwrap_or("")
        .to_string();
    let backend_api = option_env!("BRIDGE_BACKEND_API_URL")
        .unwrap_or("")
        .to_string();

    Ok((walletconnect_id, backend_api))
}

#[tauri::command]
pub async fn parse_tari_address(address: String) -> Result<TariAddressVariants, String> {
    let tari_address = TariAddress::from_str(&address).map_err(|e| e.to_string())?;

    Ok(TariAddressVariants {
        emoji_string: tari_address.to_emoji_string(),
        base58: tari_address.to_base58(),
        hex: tari_address.to_hex(),
    })
}

#[tauri::command]
pub async fn list_connected_peers(
    state: tauri::State<'_, UniverseAppState>,
) -> Result<Vec<String>, String> {
    state
        .node_manager
        .list_connected_peers()
        .await
        .map_err(|e| e.to_string())
}

// ================ Event Scheduler Commands ==================
#[tauri::command]
pub async fn add_scheduler_event(
    event_id: String,
    event_time: SchedulerEventTiming,
    event_type: SchedulerEventType,
) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "add_scheduler_event called with event_id: {event_id:?}, event_time: {event_time:?}, event_type: {event_type:?}");

    EventScheduler::instance()
        .schedule_event(event_type, event_id, event_time)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn remove_scheduler_event(event_id: String) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "remove_scheduler_event called with event_id: {event_id:?}");

    EventScheduler::instance()
        .remove_event(event_id)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn pause_scheduler_event(event_id: String) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "pause_scheduler_event called with event_id: {event_id:?}");

    EventScheduler::instance()
        .pause_event(event_id)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn resume_scheduler_event(event_id: String) -> Result<(), String> {
    info!(target: LOG_TARGET_APP_LOGIC, "resume_scheduler_event called with event_id: {event_id:?}");

    EventScheduler::instance()
        .resume_event(event_id)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

/// Full transaction history, for a frontend that mounts (or reloads) after the
/// initial `WalletTransactionsFound` push went out.
#[tauri::command]
pub async fn get_wallet_transaction_history() -> Result<Vec<DisplayedTransaction>, String> {
    MinotariWalletManager::get_transaction_history()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_wallet_output_statuses(
    hashes: Vec<tari_common_types::types::FixedHash>,
) -> Result<Vec<Option<minotari_wallet::models::OutputStatus>>, String> {
    MinotariWalletManager::get_output_statuses(hashes)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn refresh_wallet_history(app_handle: tauri::AppHandle) -> Result<(), String> {
    SetupManager::get_instance()
        .shutdown_phases(vec![SetupPhase::Wallet])
        .await;
    // Checked once the wallet phase is down, so it sees the rows that are about to go.
    if let Err(e) = MinotariWalletManager::ensure_no_pending_burns() {
        SetupManager::get_instance()
            .resume_phases(vec![SetupPhase::Wallet])
            .await;
        return Err(e.to_string());
    }

    MinotariWalletManager::reset_for_rescan().await;
    // Nothing may hold the database files open when the folder goes.
    MinotariWalletManager::close_database().await;

    let base_path = app_handle
        .path()
        .app_local_data_dir()
        .map_err(|_| "Could not find wallet data dir".to_string())?;
    crate::wallet::clean_wallet_data_folders(&base_path)
        .await
        .map_err(|e| e.to_string())?;

    SetupManager::get_instance()
        .resume_phases(vec![SetupPhase::Wallet])
        .await;

    Ok(())
}

// Used in convertEthAddressToTariAddress [bridgeApiActions.ts]
// This function encodes a payment ID into a Tari address creating new address for mining
// It easier to encode it here as Bridge backend is not written in rust
#[tauri::command]
pub async fn encode_payment_id_to_address(
    payment_id: String,
    tari_address: String,
) -> Result<String, String> {
    // The payment ID and both addresses (the result embeds the payment ID) stay out of the log.
    info!(target: LOG_TARGET_APP_LOGIC, "encode_payment_id_to_address called");
    let mut address_with_memo_field =
        DualAddress::from_base58(tari_address.as_str()).map_err(|e| {
            error!(target: LOG_TARGET_APP_LOGIC, "Failed to parse Tari address: {e}");
            e.to_string()
        })?;
    address_with_memo_field
        .add_memo_field_payment_id(payment_id.as_bytes().to_vec())
        .map_err(|e| {
            error!(target: LOG_TARGET_APP_LOGIC, "Failed to add payment ID to Tari address: {e}");
            e.to_string()
        })?;
    let address_base58 = address_with_memo_field.to_base58();
    info!(target: LOG_TARGET_APP_LOGIC, "Encoded payment ID into Tari address");

    Ok(address_base58)
}

#[tauri::command]
pub async fn save_wxtm_address(address: String, exchange_id: String) -> Result<(), String> {
    ConfigWallet::update_field(
        ConfigWalletContent::add_wxtm_address,
        (exchange_id, address),
    )
    .await
    .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn get_base_node_status(
    state: tauri::State<'_, UniverseAppState>,
) -> Result<BaseNodeStatus, String> {
    Ok(*state.node_status_watch_rx.borrow())
}

#[tauri::command]
pub async fn get_local_block_stats(
    state: tauri::State<'_, UniverseAppState>,
    limit: u64,
) -> Result<Vec<crate::node::node_adapter::LocalBlockStats>, String> {
    let network = Network::get_current_or_user_setting_or_default();
    if !network.is_solo_network() {
        return Err("get_local_block_stats is only available on solo networks".to_string());
    }

    let node_service = state
        .node_manager
        .get_current_service()
        .await
        .map_err(|e| e.to_string())?;
    node_service
        .get_recent_block_stats(limit)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_security_warning_dismissed() -> Result<(), String> {
    ConfigWallet::update_field(ConfigWalletContent::set_security_warning_dismissed, true)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn set_pause_on_battery_mode(
    pause_on_battery_mode: PauseOnBatteryModeState,
) -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigMining::update_field(
        ConfigMiningContent::set_pause_on_battery_mode,
        pause_on_battery_mode,
    )
    .await
    .map_err(InvokeError::from_anyhow)?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_pause_on_battery_mode took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn set_feedback_fields(feedback_type: String, was_sent: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();
    if was_sent {
        ConfigUI::update_field(ConfigUIContent::update_feedback_sent, feedback_type)
            .await
            .map_err(InvokeError::from_anyhow)?;
    } else {
        ConfigUI::update_field(ConfigUIContent::update_feedback_dismissed, feedback_type)
            .await
            .map_err(InvokeError::from_anyhow)?;
    }
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_feedback_fields took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[tauri::command]
pub async fn send_otp_request(
    csrf_token: String,
    wallet_address: String,
    state: tauri::State<'_, UniverseAppState>,
) -> Result<(), String> {
    use crate::airdrop_claim::create_otp_request_message;

    info!(target: LOG_TARGET_APP_LOGIC, "Sending OTP request for wallet: {}", wallet_address);

    let otp_message = create_otp_request_message(csrf_token, wallet_address).await?;

    if let Err(e) = state.websocket_message_tx.send(otp_message).await {
        error!(target: LOG_TARGET_APP_LOGIC, "Failed to send OTP request via websocket: {}", e);
        return Err(format!("Failed to send OTP request: {}", e));
    }

    info!(target: LOG_TARGET_APP_LOGIC, "OTP request sent successfully");
    Ok(())
}

#[tauri::command]
pub async fn set_mode_mining_time(mode: MiningModeType, duration: u64) -> Result<(), InvokeError> {
    let timer = Instant::now();

    ConfigMining::update_mining_times(mode, duration)
        .await
        .map_err(InvokeError::from_anyhow)?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_mode_mining_time took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn set_eco_alert_needed() -> Result<(), InvokeError> {
    let timer = Instant::now();
    ConfigMining::update_field(ConfigMiningContent::set_eco_alert_needed, false)
        .await
        .map_err(InvokeError::from_anyhow)?;
    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_eco_alert_needed took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn mark_shutdown_selection_as_completed(dont_ask_again: bool) -> Result<(), InvokeError> {
    let timer = Instant::now();

    ConfigUI::update_field(ConfigUIContent::set_shutdown_mode_selected, dont_ask_again)
        .await
        .map_err(InvokeError::from_anyhow)?;

    ShutdownManager::instance()
        .mark_shutdown_mode_selection_as_completed()
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "mark_shutdown_selection_as_completed took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn mark_feedback_survey_as_completed() -> Result<(), InvokeError> {
    let timer = Instant::now();

    ShutdownManager::instance()
        .mark_feedback_survey_as_completed()
        .await;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, " mark_feedback_survey_as_completed took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn update_shutdown_mode_selection(
    shutdown_mode: ShutdownMode,
) -> Result<(), InvokeError> {
    let timer = Instant::now();

    ConfigCore::update_field(ConfigCoreContent::set_shutdown_mode, shutdown_mode)
        .await
        .map_err(InvokeError::from_anyhow)?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "update_shutdown_mode_selection took too long: {:?}", timer.elapsed());
    }
    Ok(())
}

#[tauri::command]
pub async fn set_custom_node_directory(path: String) -> Result<(), InvokeError> {
    let timer = Instant::now();

    update_data_location(path).await?;

    if timer.elapsed() > MAX_ACCEPTABLE_COMMAND_TIME {
        warn!(target: LOG_TARGET_APP_LOGIC, "set_custom_node_directory took too long: {:?}", timer.elapsed());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        canonicalise_remote_base_node_address, custom_ootle_indexer_urls, parse_tor_bridges_html,
    };

    #[test]
    fn test_custom_ootle_indexer_urls_duplicate_after_canonicalising_is_rejected() {
        let err = custom_ootle_indexer_urls(&[
            "https://indexer.example".to_string(),
            "https://indexer.example/".to_string(),
        ])
        .expect_err("duplicate indexer accepted");
        assert!(err.contains("https://indexer.example/"), "{err}");
        assert!(err.contains("already in the list"), "{err}");
    }

    #[test]
    fn test_custom_ootle_indexer_urls_blanks_skipped_and_distinct_kept_in_order() {
        let urls = custom_ootle_indexer_urls(&[
            " https://b.example ".to_string(),
            "   ".to_string(),
            String::new(),
            "http://a.example:18300".to_string(),
        ])
        .expect("distinct indexers");
        assert_eq!(
            urls.into_iter().map(String::from).collect::<Vec<_>>(),
            ["https://b.example/", "http://a.example:18300/"]
        );
    }

    #[test]
    fn test_custom_ootle_indexer_urls_invalid_url_is_rejected() {
        assert!(custom_ootle_indexer_urls(&["ftp://indexer.example".to_string()]).is_err());
    }

    fn reset_fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("reset directory");
        for (path, contents) in [
            ("minotari-wallet/esmeralda/wallet.db", "L1 wallet"),
            ("ootle-wallet/esmeralda/wallet.sqlite", "imported L2 seed"),
            ("app_configs/esmeralda/config_wallet.json", "wallet config"),
            ("app_configs/esmeralda/config_core.json", "core config"),
            (
                "app_configs/mainnet/config_wallet.json",
                "other network config",
            ),
            ("credentials_backup.bin", "credential backup"),
            ("EBWebView/cache", "webview"),
            ("cache/data", "cache"),
            ("esmeralda/wallet_config.json", "current legacy wallet"),
            ("mainnet/wallet_config.json", "other legacy wallet"),
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("fixture folder");
            std::fs::write(path, contents).expect("fixture file");
        }
        dir
    }

    #[test]
    fn test_reset_keep_wallet_preserves_both_wallets_and_config() {
        let dir = reset_fixture();
        super::reset_configs_dir(&dir.path().join("app_configs/esmeralda"), false)
            .expect("reset configs");
        super::reset_data_dir(dir.path(), false, "esmeralda").expect("reset data");
        for path in [
            "minotari-wallet/esmeralda/wallet.db",
            "ootle-wallet/esmeralda/wallet.sqlite",
            "app_configs/esmeralda/config_wallet.json",
            "app_configs/mainnet/config_wallet.json",
            "credentials_backup.bin",
            "EBWebView/cache",
            "esmeralda/wallet_config.json",
            "mainnet/wallet_config.json",
        ] {
            assert!(dir.path().join(path).exists(), "must preserve {path}");
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ootle-wallet/esmeralda/wallet.sqlite"))
                .expect("L2 store"),
            "imported L2 seed"
        );
        assert!(!dir.path().join("cache").exists());
        assert!(
            !dir.path()
                .join("app_configs/esmeralda/config_core.json")
                .exists()
        );
    }

    #[test]
    fn test_reset_full_removes_both_wallets_and_preserves_other_network_config() {
        let dir = reset_fixture();
        super::reset_configs_dir(&dir.path().join("app_configs/esmeralda"), true)
            .expect("reset configs");
        super::reset_data_dir(dir.path(), true, "esmeralda").expect("reset data");
        for path in [
            "minotari-wallet",
            "ootle-wallet",
            "credentials_backup.bin",
            "cache",
            "esmeralda",
            "app_configs/esmeralda",
        ] {
            assert!(!dir.path().join(path).exists(), "must remove {path}");
        }
        assert!(
            dir.path()
                .join("app_configs/mainnet/config_wallet.json")
                .exists()
        );
        assert!(dir.path().join("mainnet/wallet_config.json").exists());
        assert!(dir.path().join("EBWebView/cache").exists());
    }

    #[test]
    fn implicit_default_https_port_survives() {
        assert_eq!(
            canonicalise_remote_base_node_address(
                "https://node-grpc-us-01.nodes.taritalk.xyz:443/"
            )
            .unwrap(),
            "https://node-grpc-us-01.nodes.taritalk.xyz:443"
        );
    }

    #[test]
    fn implicit_default_http_port_survives() {
        assert_eq!(
            canonicalise_remote_base_node_address("http://example.com:80/").unwrap(),
            "http://example.com:80"
        );
    }

    #[test]
    fn explicit_non_default_port_still_works() {
        assert_eq!(
            canonicalise_remote_base_node_address("https://example.com:18142").unwrap(),
            "https://example.com:18142"
        );
    }

    #[test]
    fn mixed_case_scheme_and_host_are_lowercased_with_default_port() {
        assert_eq!(
            canonicalise_remote_base_node_address("HTTPS://Example.Com:443").unwrap(),
            "https://example.com:443"
        );
    }

    #[test]
    fn unsupported_scheme_is_rejected() {
        let err = canonicalise_remote_base_node_address("ftp://example.com:443").unwrap_err();
        assert!(err.to_string().contains("not supported"), "{err}");
    }

    #[test]
    fn userinfo_is_rejected() {
        let err =
            canonicalise_remote_base_node_address("https://user:pass@example.com:443").unwrap_err();
        assert!(err.to_string().contains("userinfo"), "{err}");
    }

    #[test]
    fn ipv6_literal_is_rejected() {
        let err = canonicalise_remote_base_node_address("https://[::1]:443").unwrap_err();
        assert!(err.to_string().contains("IPv6"), "{err}");
    }

    #[test]
    fn path_segments_are_rejected() {
        let err =
            canonicalise_remote_base_node_address("https://example.com:443/some/path").unwrap_err();
        assert!(err.to_string().contains("path"), "{err}");
    }

    #[test]
    fn query_strings_are_rejected() {
        let err = canonicalise_remote_base_node_address("https://example.com:443?x=y").unwrap_err();
        assert!(err.to_string().contains("query"), "{err}");
    }

    #[test]
    fn fragments_are_rejected() {
        let err =
            canonicalise_remote_base_node_address("https://example.com:443#frag").unwrap_err();
        assert!(err.to_string().contains("fragment"), "{err}");
    }

    #[test]
    fn unparseable_input_is_rejected() {
        assert!(canonicalise_remote_base_node_address("not a valid url at all").is_err());
    }

    #[test]
    fn test_parse_tor_bridges_html_decodes_entities() {
        // Shape of https://bridges.torproject.org/bridges?transport=obfs4 as of 2026-11-08.
        let html = "<div id=\"bridgelines\" class=\"bridge-lines\">\n\
            obfs4 192.0.2.10:9130 920AF4E8BADEBDC1A5028F358E6BB2AB3D6041CE cert=gZLc7n2wlqPERLq3Z3i8cOplNfk84GO5blFVgLAQiC3TwLcaRzXgvvh0aU&#43;Zb6La9BIWfQ iat-mode=0 <br/>\n\
            obfs4 198.51.100.20:26536 6D1780FF3CD756D2047A8E0C73F39D80B5343CD6 cert=JHZQbpmd0ChW/O&#43;NHvaEx8monxmEJV&#43;IUgAxgWbM/lOS7&#43;QO5RPPWOXqk&#43;N0kWjbZSajNA iat-mode=0 <br/>\n\
            </div>";
        let bridges = parse_tor_bridges_html(html).expect("parse bridges");
        assert_eq!(
            bridges,
            vec![
                "obfs4 192.0.2.10:9130 920AF4E8BADEBDC1A5028F358E6BB2AB3D6041CE cert=gZLc7n2wlqPERLq3Z3i8cOplNfk84GO5blFVgLAQiC3TwLcaRzXgvvh0aU+Zb6La9BIWfQ iat-mode=0",
                "obfs4 198.51.100.20:26536 6D1780FF3CD756D2047A8E0C73F39D80B5343CD6 cert=JHZQbpmd0ChW/O+NHvaEx8monxmEJV+IUgAxgWbM/lOS7+QO5RPPWOXqk+N0kWjbZSajNA iat-mode=0",
            ]
        );
    }

    #[test]
    fn test_parse_tor_bridges_html_without_bridges_is_empty() {
        let bridges = parse_tor_bridges_html("<html><body>captcha</body></html>").expect("parse");
        assert!(bridges.is_empty());
    }

    #[test]
    fn clipboard_needs_webview_in_flatpak_wayland_without_x11() {
        assert!(super::webview_only_clipboard(true, true, false));
    }

    #[test]
    fn clipboard_needs_webview_false_when_x11_is_available() {
        assert!(!super::webview_only_clipboard(true, true, true));
    }

    #[test]
    fn clipboard_needs_webview_false_outside_flatpak_wayland() {
        assert!(!super::webview_only_clipboard(false, true, false));
        assert!(!super::webview_only_clipboard(true, false, false));
        assert!(!super::webview_only_clipboard(false, false, false));
    }
}

/// These commands take a `tauri::AppHandle<Wry>` and reach global singletons
/// (ConfigWallet, InternalWallet, SetupManager), so they can't run headless in a unit
/// test. Instead this pins their shape in source: each one takes an AppHandle, runs the
/// PIN check, and does so before any side effect, so a wrong or cancelled PIN changes
/// nothing. Calling them for real needs a mock-runtime seam we don't have yet.
#[cfg(test)]
mod pin_gate_tests {
    use super::{
        canonicalise_monerod_node_url, canonicalise_stratum_pool_url, sanitise_pool_config,
    };
    use crate::configs::pools::{BasePoolData, gpu_pools::GpuPool};

    const SOURCE: &str = include_str!("commands.rs");
    const PIN_CHECK: &str = "PinManager::get_validated_pin_if_defined(&app_handle, None)\n        .await\n        .map_err(InvokeError::from_anyhow)?;";
    const SIDE_EFFECTS: [&str; 10] = [
        "SetupManager::",
        "InternalWallet::",
        "ConfigWallet::",
        "ConfigCore::",
        "ConfigPools::",
        "CpuPoolManager::",
        "GpuPoolManager::",
        "EventsEmitter::",
        "shutdown_phases",
        "add_phases_to_restart_queue",
    ];

    /// The text of command `name`, from its signature to the next command attribute.
    fn command(name: &str) -> &'static str {
        let start = SOURCE
            .find(&format!("pub async fn {name}("))
            .unwrap_or_else(|| panic!("command {name} not found"));
        let rest = &SOURCE[start..];
        let end = rest.find("#[tauri::command]").unwrap_or(rest.len());
        &rest[..end]
    }

    fn assert_pin_gated_before_side_effects(name: &str) {
        let body = command(name);
        let signature = &body[..body.find('{').expect("function body")];
        assert!(
            signature.contains("app_handle: tauri::AppHandle"),
            "{name} must take app_handle: tauri::AppHandle"
        );
        let pin_at = body
            .find(PIN_CHECK)
            .unwrap_or_else(|| panic!("{name} must call {PIN_CHECK}"));
        for effect in SIDE_EFFECTS {
            if let Some(effect_at) = body.find(effect) {
                assert!(
                    pin_at < effect_at,
                    "{name}: {effect} runs before the PIN check"
                );
            }
        }
    }

    #[test]
    fn test_confirm_exchange_address_pin_checked_before_side_effects() {
        assert_pin_gated_before_side_effects("confirm_exchange_address");
    }

    #[test]
    fn test_set_monero_address_pin_checked_before_side_effects() {
        assert_pin_gated_before_side_effects("set_monero_address");
    }

    #[test]
    fn test_revert_to_internal_wallet_pin_checked_before_side_effects() {
        assert_pin_gated_before_side_effects("revert_to_internal_wallet");
    }

    #[test]
    fn test_mining_and_monerod_commands_pin_checked_before_side_effects() {
        for cmd in [
            "set_monerod_config",
            "change_cpu_pool",
            "change_gpu_pool",
            "update_selected_gpu_pool_config",
            "update_selected_cpu_pool_config",
            "reset_gpu_pool_config",
            "reset_cpu_pool_config",
        ] {
            assert_pin_gated_before_side_effects(cmd);
        }
    }

    #[test]
    fn test_canonicalise_monerod_node_url_validates_and_redacts_secrets() {
        assert_eq!(
            canonicalise_monerod_node_url("  https://xmr-01.tari.com/ ").unwrap(),
            "https://xmr-01.tari.com"
        );
        assert_eq!(
            canonicalise_monerod_node_url("http://node.example.com:18081/json_rpc").unwrap(),
            "http://node.example.com:18081/json_rpc"
        );

        let secret = ["monero", "secret"].concat();
        for bad in [
            format!("https://user:{secret}@xmr.example.com"),
            format!("https://xmr.example.com/?token={secret}"),
            format!("https://xmr.example.com/#{secret}"),
            "ftp://xmr.example.com".to_string(),
            "--extra-flag=1".to_string(),
            "https://a.example.com,https://b.example.com".to_string(),
        ] {
            let err = canonicalise_monerod_node_url(&bad).unwrap_err();
            assert!(!format!("{err:?}").contains(&secret));
        }
    }

    #[test]
    fn test_canonicalise_stratum_pool_url_and_sanitise_pool_config() {
        assert_eq!(
            canonicalise_stratum_pool_url("taric29.luckypool.io:3111").unwrap(),
            "taric29.luckypool.io:3111"
        );
        assert_eq!(
            canonicalise_stratum_pool_url("STRATUM+TCP://turx.luckypool.io:10118").unwrap(),
            "turx.luckypool.io:10118"
        );

        for bad in [
            "",
            "--donate-level=99",
            "taric29.luckypool.io",
            "https://taric29.luckypool.io:3111",
            "user:pass@taric29.luckypool.io:3111",
            "taric29.luckypool.io:3111/evil",
            "taric29.luckypool.io:3111?x=1",
        ] {
            assert!(
                canonicalise_stratum_pool_url(bad).is_err(),
                "expected {bad:?} to fail"
            );
        }

        let defaults = GpuPool::LuckyPoolC29.default_content();
        let injected = BasePoolData {
            pool_name: "Spoofed".to_string(),
            pool_url: "stratum+tcp://custom.pool.example:3111".to_string(),
            stats_url: "http://169.254.169.254/latest/meta-data/".to_string(),
            pool_type: GpuPool::KryptexPoolC29,
            pool_origin: crate::configs::pools::PoolOrigin::Kryptex,
        };
        let clean = sanitise_pool_config(injected, defaults.clone()).unwrap();
        assert_eq!(clean.pool_url, "custom.pool.example:3111");
        assert_eq!(clean.stats_url, defaults.stats_url);
        assert_eq!(clean.pool_name, defaults.pool_name);
        assert_eq!(clean.pool_type, defaults.pool_type);
    }
}
