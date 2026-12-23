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

//! Headless mode support for test-mode builds.
//! Starts the backend with remote-ui WebSocket and file-backed credentials.
//!
//! # State replay
//!
//! Backend events are fire-once: config loads and module-status changes are
//! emitted while setup runs, before any WebSocket client has connected. So
//! that late-joining clients (fresh Playwright browser contexts, reconnects)
//! see correct state, every replayable `backend_state_update` event that
//! flows through the forwarder is cached — the *last real payload* per event
//! type. The cache is replayed:
//!
//! - when a WebSocket client connects (covers reconnects, where frontend
//!   listeners are already registered), and
//! - when the frontend invokes `frontend_ready` (covers fresh page loads,
//!   deterministically after the frontend has registered its listeners).
//!
//! Replayed events are real state, never synthesized — if a module failed,
//! clients see `Failed`, not a hardcoded `Initialized`.

#![cfg(feature = "test-mode")]

use log::{error, info};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, OnceLock};
use tauri::AppHandle;
use tauri::Listener;
use tauri::Manager;
use tokio::sync::RwLock;

use crate::LOG_TARGET_APP_LOGIC;
use crate::events_emitter::EventsEmitter;
use crate::file_credential_store;
use crate::setup::setup_manager::SetupManager;
use crate::utils;

/// Last real payload seen for each replayable event, keyed by event type
/// (plus a discriminator for per-module / per-phase events).
static REPLAY_CACHE: LazyLock<RwLock<HashMap<String, serde_json::Value>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

/// Work for the single forwarder task. Live events and snapshot replays share
/// one queue so a replay can never overtake, or be overtaken by, a live event.
enum Forward {
    Event(String),
    Replay,
}

static FORWARDER: OnceLock<tokio::sync::mpsc::UnboundedSender<Forward>> = OnceLock::new();

/// Returns the cache key for a `backend_state_update` event, or `None` if
/// the event is transient (dialog triggers, one-shot prompts) and must not
/// be replayed to late-joining clients.
fn replay_cache_key(event: &serde_json::Value) -> Option<String> {
    let event_type = event.get("event_type")?.as_str()?;
    let key = match event_type {
        // Keyed per module — one entry each for CpuMining / GpuMining / Wallet.
        "UpdateAppModuleStatus" => {
            let module = event.pointer("/payload/module")?.as_str()?;
            format!("{event_type}:{module}")
        }
        // Keyed per setup phase.
        "SetupProgressUpdate" => {
            let phase = event.pointer("/payload/setup_phase")?.as_str()?;
            format!("{event_type}:{phase}")
        }
        // Singleton state events — last one wins.
        "ConfigCoreLoaded"
        | "ConfigUILoaded"
        | "ConfigWalletLoaded"
        | "ConfigMiningLoaded"
        | "ConfigPoolsLoaded"
        | "ConfigMcpLoaded"
        | "SelectedTariAddressChanged"
        | "WalletBalanceUpdate"
        | "WalletScanningProgressUpdate"
        | "WalletUIModeChanged"
        | "L2WalletStateUpdate"
        | "L2NetworkStats"
        | "BaseNodeUpdate"
        | "NodeTypeUpdate"
        | "TorFallback"
        | "UpdateCpuMinerControlsState"
        | "UpdateGpuMinerControlsState"
        | "GpuDevicesUpdate"
        | "DetectedDevices"
        | "NewBlockHeight"
        | "NetworkStatus"
        | "ConnectionStatus"
        | "ExchangeIdChanged"
        | "DisabledPhases"
        | "StuckOnOrphanChain"
        | "AvailableMiners"
        | "UpdateSelectedMiner"
        // PinLocked is a one-shot STATE event (emitted when a PIN is
        // created/cleared), not a dialog trigger. Fresh pages must learn a
        // PIN is set, or frontend-gated flows (e.g. MCP token reveal) skip
        // their PIN prompt. Replaying the last value is correct.
        | "PinLocked"
        // Fresh pages also need this flag to recognize a backed-up wallet.
        | "SeedBackedUp"
        // MCP server running/port. Without it a page that loads after the
        // server (re)starts, e.g. right after a port change, shows "Stopped".
        | "McpServerStatusUpdate"
        | "CloseSplashscreen" => event_type.to_string(),
        // Periodic metric streams (CpuMiningUpdate, GpuMiningUpdate,
        // pool stats) are intentionally NOT replayed: their emitters stop
        // when mining stops, so a cached sample can assert is_mining=true
        // long after the miner exited. A fresh page correctly defaults to
        // not-mining and picks the stream up within seconds if it runs.
        //
        // WalletTransactionsCleared is deliberately absent too: it is a
        // transient "drop what you have" signal, not state. A fresh client has
        // nothing to clear, and replaying it would wipe the transaction list
        // that WalletTransactionsFound is about to refill.
        //
        // Everything else (ShowReleaseNotes, AskForRestart, PIN dialogs,
        // shutdown prompts, ...) is also intentionally not replayed.
        _ => return None,
    };
    Some(key)
}

/// Replay priority: configs first so stores are populated before dependent
/// state (module status, balances) lands. Within a group the order is the
/// sorted cache key, which keeps replay deterministic run-to-run.
fn replay_priority(key: &str) -> u8 {
    if key.starts_with("Config") {
        0
    } else if key.starts_with("UpdateAppModuleStatus") {
        2
    } else if key.starts_with("CloseSplashscreen") {
        3
    } else {
        1
    }
}

/// Broadcast the cached state snapshot to all connected WebSocket clients.
/// Safe to call at any time; a no-op when remote-ui isn't running. Queued
/// behind the live events already forwarded, so it is never stale.
pub async fn replay_state_snapshot(_app_handle: &AppHandle) {
    if let Some(forwarder) = FORWARDER.get() {
        forwarder.send(Forward::Replay).ok();
    }
}

async fn send_snapshot(remote_ui: &tauri_remote_ui::RemoteUi) {
    let mut entries: Vec<(String, serde_json::Value)> = REPLAY_CACHE
        .read()
        .await
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    entries.sort_by(|a, b| {
        replay_priority(&a.0)
            .cmp(&replay_priority(&b.0))
            .then_with(|| a.0.cmp(&b.0))
    });
    let count = entries.len();
    for (_key, event) in entries {
        remote_ui.emit_ordered("backend_state_update", event).await;
    }
    info!(target: LOG_TARGET_APP_LOGIC, "Headless: replayed {count} cached state events");
}

/// Initialize the file-backed credential store for headless mode.
pub fn init_credential_store(app_handle: &AppHandle) {
    let credential_dir = app_handle
        .path()
        .app_config_dir()
        .expect("Could not get app config dir")
        .join("credentials");
    file_credential_store::set_store_dir(credential_dir.clone());
    keyring::set_default_credential_builder(file_credential_store::default_credential_builder());
    info!(target: LOG_TARGET_APP_LOGIC, "Headless: using file-backed credential store at {:?}", credential_dir);
}

/// Make the hidden native webview inert. The webview must stay alive —
/// tauri-remote-ui evals invoke() calls through it — but it must NOT run
/// the app frontend: a second live frontend reacts to backend events
/// (auto stop/start mining, config writes) and races the test-driven
/// page. Navigating to blank.html kills the app's JS context; Tauri
/// re-injects `__TAURI_INTERNALS__` on the new page, so the invoke
/// bridge keeps working.
fn neutralize_webview(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window("main") {
        match window.url() {
            Ok(mut url) => {
                url.set_path("/blank.html");
                if let Err(e) = window.navigate(url) {
                    error!(target: LOG_TARGET_APP_LOGIC, "Headless: failed to navigate webview to blank.html: {e:?}");
                } else {
                    info!(target: LOG_TARGET_APP_LOGIC, "Headless: webview navigated to blank.html (app frontend inert)");
                }
            }
            Err(e) => {
                error!(target: LOG_TARGET_APP_LOGIC, "Headless: could not read webview URL: {e:?}");
            }
        }
    }
}

/// Start the headless backend: remote-ui WebSocket + setup pipeline.
pub fn start_headless(handle_clone: AppHandle) {
    info!(target: LOG_TARGET_APP_LOGIC, "Headless mode: starting backend with remote-ui");
    tauri::async_runtime::spawn(async move {
        EventsEmitter::load_app_handle(handle_clone.clone()).await;
        neutralize_webview(&handle_clone);
        start_remote_ui(&handle_clone).await;
        utils::app_flow_utils::FrontendReadyChannel::current().set_ready();
        info!(target: LOG_TARGET_APP_LOGIC, "Headless: frontend ready channel set (after remote-ui)");
        SetupManager::get_instance()
            .start_setup(handle_clone.clone())
            .await;
        SetupManager::spawn_sleep_mode_handler().await;
    });
}

async fn start_remote_ui(handle: &AppHandle) {
    use tauri_remote_ui::RemoteUiExt;
    let mut config = tauri_remote_ui::RemoteUiConfig::default()
        .set_port(Some(9515))
        .enable_application_ui();
    if std::env::var("REMOTE_UI_BIND_ALL").as_deref() == Ok("1") {
        info!(target: LOG_TARGET_APP_LOGIC, "REMOTE_UI_BIND_ALL set: binding remote-ui to 0.0.0.0");
        config = config.set_allowed_origin(tauri_remote_ui::OriginType::Any);
    }
    if let Err(e) = handle.start_remote_ui(config).await {
        error!(target: LOG_TARGET_APP_LOGIC, "Failed to start remote UI: {e:?}");
        return;
    }
    info!(target: LOG_TARGET_APP_LOGIC, "Remote UI available at http://localhost:9515");

    // Forward every backend event over the WebSocket and record replayable
    // ones in the cache so they can be re-sent to late-joining clients. One
    // task drains the events in emit order: a task per event could cache (and
    // forward) a quick stopped-then-running pair the wrong way round.
    let (events_tx, mut events_rx) = tokio::sync::mpsc::unbounded_channel::<Forward>();
    FORWARDER.set(events_tx.clone()).ok();
    handle.listen("backend_state_update", move |event| {
        events_tx
            .send(Forward::Event(event.payload().to_string()))
            .ok();
    });
    let forward_handle = handle.clone();
    tauri::async_runtime::spawn(async move {
        while let Some(work) = events_rx.recv().await {
            let remote_ui_state = forward_handle.state::<Arc<RwLock<tauri_remote_ui::RemoteUi>>>();
            let remote_ui = remote_ui_state.read().await;
            match work {
                Forward::Replay => send_snapshot(&remote_ui).await,
                Forward::Event(payload_str) => {
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&payload_str) else {
                        continue;
                    };
                    if let Some(key) = replay_cache_key(&value) {
                        REPLAY_CACHE.write().await.insert(key, value.clone());
                    }
                    remote_ui.emit_ordered("backend_state_update", value).await;
                }
            }
        }
    });

    // When a WebSocket client connects, replay the current state snapshot.
    // This covers reconnects (listeners already registered on the page).
    // Fresh page loads are additionally covered by the frontend_ready hook,
    // which fires after the frontend has registered its event listeners.
    let connect_handle = handle.clone();
    handle.listen(tauri_remote_ui::CLIENT_CONNECTED_EVENT, move |_event| {
        let handle = connect_handle.clone();
        tauri::async_runtime::spawn(async move {
            replay_state_snapshot(&handle).await;
        });
    });
}

#[cfg(test)]
mod tests {
    use super::replay_cache_key;
    use serde_json::json;

    #[test]
    fn mcp_server_status_is_replayed_last_one_wins() {
        let event = json!({"event_type": "McpServerStatusUpdate", "payload": {"running": true, "port": 19223}});
        assert_eq!(
            replay_cache_key(&event).as_deref(),
            Some("McpServerStatusUpdate")
        );
    }

    #[test]
    fn wallet_security_state_is_replayed_to_fresh_pages() {
        for event_type in ["PinLocked", "SeedBackedUp"] {
            let event = json!({"event_type": event_type, "payload": true});
            assert_eq!(replay_cache_key(&event).as_deref(), Some(event_type));
        }
    }

    #[test]
    fn transient_events_are_not_replayed() {
        let event = json!({"event_type": "ShowReleaseNotes", "payload": null});
        assert_eq!(replay_cache_key(&event), None);
    }
}
