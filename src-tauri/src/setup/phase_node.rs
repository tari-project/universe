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

use super::{
    listeners::SetupFeaturesList,
    setup_manager::PhaseStatus,
    trait_setup_phase::{SetupConfiguration, SetupPhaseImpl},
    utils::{setup_default_adapter::SetupDefaultAdapter, timeout_watcher::TimeoutWatcher},
};
use crate::{
    LOG_TARGET_APP_LOGIC, UniverseAppState,
    binaries::{Binaries, BinaryResolver},
    configs::{config_core::ConfigCore, trait_config::ConfigImpl},
    events_emitter::EventsEmitter,
    events_manager::EventsManager,
    node::node_manager::{NodeManagerError, STOP_ON_ERROR_CODES},
    progress_trackers::{
        progress_plans::SetupStep,
        progress_stepper::{ProgressStepper, ProgressStepperBuilder},
    },
    setup::setup_manager::SetupPhase,
    tasks_tracker::TasksTrackers,
    tor_manager::wait_for_tor_restart_ready,
    wallet::minotari_wallet::MinotariWalletManager,
};
use anyhow::Error;
use log::{error, info, warn};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{collections::HashMap, time::Duration};
use tari_shutdown::ShutdownSignal;
use tauri::{AppHandle, Manager};
use tokio::{
    sync::{
        Mutex,
        watch::{self, Sender},
    },
    time::{Interval, interval},
};
use tokio_util::task::TaskTracker;

#[derive(Clone, Default)]
pub struct NodeSetupPhaseAppConfiguration {
    use_tor: bool,
    base_node_grpc_address: String,
    custom_data_dir: Option<PathBuf>,
}

pub struct NodeSetupPhase {
    app_handle: AppHandle,
    progress_stepper: Mutex<ProgressStepper>,
    setup_configuration: SetupConfiguration,
    status_sender: Sender<PhaseStatus>,
    #[allow(dead_code)]
    setup_features: SetupFeaturesList,
    timeout_watcher: TimeoutWatcher,
    /// Tor watcher restart count when the node last read Tor's control port and cookie, so a Tor
    /// restart while the node is still starting up isn't missed.
    tor_restarts_at_node_start: AtomicU64,
}

impl SetupPhaseImpl for NodeSetupPhase {
    type AppConfiguration = NodeSetupPhaseAppConfiguration;

    async fn new(
        app_handle: AppHandle,
        status_sender: Sender<PhaseStatus>,
        configuration: SetupConfiguration,
        setup_features: SetupFeaturesList,
    ) -> Self {
        let timeout_watcher = TimeoutWatcher::new(configuration.setup_timeout_duration);
        Self {
            app_handle: app_handle.clone(),
            progress_stepper: Mutex::new(Self::create_progress_stepper(
                app_handle,
                status_sender.clone(),
                timeout_watcher.get_sender(),
            )),
            setup_configuration: configuration,
            status_sender,
            setup_features,
            timeout_watcher,
            tor_restarts_at_node_start: AtomicU64::new(0),
        }
    }

    fn get_app_handle(&self) -> &AppHandle {
        &self.app_handle
    }

    fn get_status_sender(&self) -> &Sender<PhaseStatus> {
        &self.status_sender
    }

    async fn get_shutdown_signal(&self) -> ShutdownSignal {
        TasksTrackers::current().node_phase.get_signal().await
    }
    async fn get_task_tracker(&self) -> TaskTracker {
        TasksTrackers::current().node_phase.get_task_tracker().await
    }
    fn get_phase_dependencies(&self) -> Vec<tokio::sync::watch::Receiver<PhaseStatus>> {
        self.setup_configuration
            .listeners_for_required_phases_statuses
            .clone()
    }
    fn get_phase_id(&self) -> SetupPhase {
        SetupPhase::Node
    }
    fn get_timeout_watcher(&self) -> &TimeoutWatcher {
        &self.timeout_watcher
    }

    fn create_progress_stepper(
        app_handle: AppHandle,
        status_sender: Sender<PhaseStatus>,
        timeout_watcher_sender: Sender<u64>,
    ) -> ProgressStepper {
        ProgressStepperBuilder::new()
            .add_incremental_step(SetupStep::BinariesTor, false)
            .add_incremental_step(SetupStep::BinariesNode, true)
            .add_step(SetupStep::StartTor, false)
            .add_incremental_step(SetupStep::MigratingDatabase, true)
            .add_step(SetupStep::StartingNode, true)
            .add_incremental_step(SetupStep::StartingNode, true)
            .build(
                app_handle.clone(),
                timeout_watcher_sender,
                status_sender,
                SetupPhase::Node,
            )
    }

    async fn load_app_configuration() -> Result<Self::AppConfiguration, Error> {
        let config_core = ConfigCore::content().await;
        let use_tor = *config_core.use_tor();
        let base_node_grpc_address = config_core.remote_base_node_address().clone();
        let custom_data_dir = config_core.node_data_directory().clone();

        Ok(NodeSetupPhaseAppConfiguration {
            use_tor,
            base_node_grpc_address,
            custom_data_dir,
        })
    }

    async fn setup(self) {
        SetupDefaultAdapter::setup(self).await;
    }

    #[allow(clippy::too_many_lines)]
    async fn setup_inner(&self) -> Result<(), Error> {
        let app_configuration = Self::load_app_configuration().await.unwrap_or_default();

        let (data_dir, config_dir, log_dir) = self.get_app_dirs()?;
        let mut node_data_dir = data_dir.clone();
        if let Some(custom_data_dir) = app_configuration.custom_data_dir {
            node_data_dir = custom_data_dir
        }

        let state = self.app_handle.state::<UniverseAppState>();
        let node_type = state.node_manager.get_node_type().await;
        // Tor is not needed for a remote node
        let mut use_tor = app_configuration.use_tor && node_type.is_local();

        let binary_resolver = BinaryResolver::current();
        let mut progress_stepper = self.progress_stepper.lock().await;

        let tor_binary_progress_tracker =
            progress_stepper.track_step_incrementally(SetupStep::BinariesTor);
        // MacOS uses built-in libtor
        let skip_tor_binary = !use_tor || cfg!(target_os = "macos");

        // Tor steps are not required: if Tor can't be downloaded or bootstrapped, the node falls
        // back to TCP instead of blocking the node, wallet and solo mining (#3553).
        let tor_binary_result = if skip_tor_binary {
            Ok(())
        } else {
            binary_resolver
                .initialize_binary(Binaries::Tor, tor_binary_progress_tracker)
                .await
        };
        let mut tor_failure = tor_binary_result.as_ref().err().map(ToString::to_string);
        progress_stepper
            .complete_step(SetupStep::BinariesTor, || async move { tor_binary_result })
            .await?;

        let node_binary_progress_tracker =
            progress_stepper.track_step_incrementally(SetupStep::BinariesNode);

        progress_stepper
            .complete_step(SetupStep::BinariesNode, || async {
                binary_resolver
                    .initialize_binary(Binaries::MinotariNode, node_binary_progress_tracker)
                    .await
            })
            .await?;

        let start_tor_result = if skip_tor_binary || tor_failure.is_some() {
            Ok(())
        } else {
            state
                .tor_manager
                .ensure_started(data_dir.clone(), config_dir.clone(), log_dir.clone())
                .await
        };
        if let Err(e) = &start_tor_result {
            tor_failure = Some(e.to_string());
        }
        progress_stepper
            .complete_step(SetupStep::StartTor, || async move { start_tor_result })
            .await?;

        if use_tor && let Some(reason) = tor_failure {
            warn!(target: LOG_TARGET_APP_LOGIC, "Tor unavailable, starting the node over TCP: {reason}");
            use_tor = false;
            EventsEmitter::emit_tor_fallback(reason).await;
        }

        progress_stepper.complete_step(SetupStep::StartingNode, || async {
            retry_node_setup(|| async {
                let tor_restarts = state.tor_manager.restart_watch().0.borrow().num_restarts;
                self.tor_restarts_at_node_start.store(tor_restarts, Ordering::SeqCst);
                // A failed Tor may still report a port and cookie path; never hand them to a TCP node.
                let (tor_control_port, tor_cookie_path) = if use_tor {
                    (
                        state.tor_manager.get_control_port().await?,
                        state.tor_manager.get_control_cookie_path().await,
                    )
                } else {
                    (None, None)
                };
                Ok(state.node_manager.ensure_started(
                    node_data_dir.clone(),
                    config_dir.clone(),
                    log_dir.clone(),
                    use_tor,
                    tor_control_port,
                    tor_cookie_path,
                    Some(app_configuration.base_node_grpc_address.clone())
                ).await)
            }, async {
                warn!(target: LOG_TARGET_APP_LOGIC, "Node data or config is corrupt or needs a restart, deleting and trying again.");
                state.node_manager.clean_data_folder(&node_data_dir).await?;
                // The wallet db can hold the only proof of a burn that is broadcast but not mined.
                match MinotariWalletManager::ensure_no_pending_burns() {
                    Ok(()) => crate::wallet::clean_wallet_data_folders(&data_dir).await?,
                    Err(e) => warn!(target: LOG_TARGET_APP_LOGIC, "Keeping the wallet data folder: {e}"),
                }
                Ok(())
            }).await?;
            EventsManager::handle_node_type_update(&self.app_handle).await;
            Ok(())
        }).await?;

        let migration_tracker =
            progress_stepper.track_step_incrementally(SetupStep::MigratingDatabase);
        progress_stepper
            .complete_step(SetupStep::MigratingDatabase, || async {
                if node_type.is_remote() {
                    return Ok(());
                }
                if let Some(tracker) = migration_tracker {
                    state
                        .node_manager
                        .wait_migration(Some(tracker))
                        .await
                        .map_err(|e| anyhow::anyhow!("Failed to wait for node migration: {e}"))?;
                }
                Ok(())
            })
            .await?;

        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    async fn finalize_setup(&self) -> Result<(), Error> {
        let app_handle_clone: tauri::AppHandle = self.app_handle.clone();
        TasksTrackers::current()
            .node_phase.get_task_tracker().await
            .spawn(async move {
                let app_state = app_handle_clone.state::<UniverseAppState>().clone();
                let mut node_status_watch_rx = (*app_state.node_status_watch_rx).clone();
                let mut shutdown_signal = TasksTrackers::current().node_phase.get_signal().await;

                let init_node_status = *node_status_watch_rx.borrow();
                EventsEmitter::emit_base_node_update(init_node_status).await;
                let mut latest_updated_block_height = init_node_status.block_height;


                loop {
                    tokio::select! {
                _ = node_status_watch_rx.changed() => {
                    let node_status = *node_status_watch_rx.borrow();
                    let node_synced = node_status.is_synced;
                    let wallet_is_syncing = MinotariWalletManager::is_syncing().await;

                    let all_syncing_complete= !wallet_is_syncing && node_synced;
                    let latest_needs_update = all_syncing_complete && (latest_updated_block_height == 0 || node_status.block_height > latest_updated_block_height);

                   if latest_needs_update {
                        latest_updated_block_height = node_status.block_height;
                        if all_syncing_complete {
                            EventsEmitter::emit_new_block_mined(latest_updated_block_height).await;
                        }
                    }
                    EventsEmitter::emit_base_node_update(node_status).await;
                },
                _ = shutdown_signal.wait() => {
                    break;
                },
            }
                }
            });

        let app_handle_clone: tauri::AppHandle = self.app_handle.clone();
        let mut shutdown_signal = TasksTrackers::current().node_phase.get_signal().await;
        let state: tauri::State<'_, UniverseAppState> =
            app_handle_clone.state::<UniverseAppState>();
        let node_type = state.node_manager.get_node_type().await;
        let app_configuration = Self::load_app_configuration().await.unwrap_or_default();
        let use_tor =
            app_configuration.use_tor && node_type.is_local() && !cfg!(target_os = "macos");

        if use_tor {
            let tor_guards = state.tor_manager.get_entry_guards().await;
            if let Ok(tor_guards) = tor_guards {
                EventsEmitter::emit_tor_entry_guards(tor_guards).await;
            }

            let (data_dir, config_dir, log_dir) = self.get_app_dirs()?;
            let node_data_dir = app_configuration.custom_data_dir.unwrap_or(data_dir);
            let app_handle_clone: tauri::AppHandle = self.app_handle.clone();
            let tor_restarts = self.tor_restarts_at_node_start.load(Ordering::SeqCst);
            let mut shutdown_signal_clone = shutdown_signal.clone();
            TasksTrackers::current()
                .node_phase
                .get_task_tracker()
                .await
                .spawn(async move {
                    tokio::select! {
                        _ = restart_node_after_tor_restarts(app_handle_clone, node_data_dir, config_dir, log_dir, tor_restarts) => {},
                        _ = shutdown_signal_clone.wait() => {
                            info!(target: LOG_TARGET_APP_LOGIC, "Stopping node restarts on Tor restarts");
                        }
                    }
                });
        }

        let mut shutdown_signal_clone = shutdown_signal.clone();
        let app_handle_clone: tauri::AppHandle = self.app_handle.clone();
        if node_type.is_local() {
            TasksTrackers::current()
                .node_phase
                .get_task_tracker()
                .await
                .spawn(async move {
                    tokio::select! {
                        _ = wait_node_synced_with_progress(app_handle_clone) => {
                            info!(target: LOG_TARGET_APP_LOGIC, "wait_node_synced_with_progress completed")
                        },
                        _ = shutdown_signal_clone.wait() => {
                            info!(target: LOG_TARGET_APP_LOGIC, "wait_node_synced_with_progress stopped")
                        }
                    }
                });
        }

        let app_handle_clone: tauri::AppHandle = self.app_handle.clone();
        TasksTrackers::current()
            .node_phase
            .get_task_tracker()
            .await
            .spawn(async move {
                let mut interval: Interval = interval(Duration::from_secs(60));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                loop {
                    tokio::select! {
                        _ = interval.tick() => {
                            let state = app_handle_clone.state::<UniverseAppState>().inner();
                            let check_if_orphan = state
                                .node_manager
                                .check_if_is_orphan_chain()
                                .await;
                            match check_if_orphan {
                                Ok(is_stuck) => {
                                    EventsEmitter::emit_stuck_on_orphan_chain(is_stuck).await;
                                }
                                Err(ref e) => {
                                    error!(target: LOG_TARGET_APP_LOGIC, "{e}");
                                }
                            }
                        },
                        _ = shutdown_signal.wait() => {
                            info!(target: LOG_TARGET_APP_LOGIC, "Stopping periodic orphan chain checks");
                            break;
                        }
                    }
                }
            });

        let progress_stepper = self.progress_stepper.lock().await;
        let setup_warnings = progress_stepper.get_setup_warnings();
        if setup_warnings.is_empty() {
            self.status_sender.send(PhaseStatus::Success)?;
        } else {
            self.status_sender
                .send(PhaseStatus::SuccessWithWarnings(setup_warnings.clone()))?;
        }

        Ok(())
    }
}

async fn retry_node_setup<Start>(
    mut start: impl FnMut() -> Start,
    cleanup: impl std::future::Future<Output = Result<(), Error>>,
) -> Result<(), Error>
where
    Start: std::future::Future<Output = Result<Result<(), NodeManagerError>, Error>>,
{
    match start().await? {
        Ok(()) => return Ok(()),
        Err(NodeManagerError::ExitCode(code)) if STOP_ON_ERROR_CODES.contains(&code) => {
            cleanup.await?
        }
        Err(error) => {
            warn!(target: LOG_TARGET_APP_LOGIC, "Restarting node after startup failed: {error}")
        }
    }
    start().await?.map_err(Into::into)
}

/// Tari reads the Tor control cookie once at startup, so after the Tor watcher restarts Tor (new
/// cookie, possibly new port) the node's onion service silently dies. Restart the node with the
/// current values once the new Tor is ready (tari-project/universe#3555).
async fn restart_node_after_tor_restarts(
    app_handle: tauri::AppHandle,
    node_data_dir: PathBuf,
    config_dir: PathBuf,
    log_dir: PathBuf,
    mut last_restarts: u64,
) {
    let state = app_handle.state::<UniverseAppState>();
    // Start from the count the node was started against, and leave the current stats unseen, so a
    // Tor restart that happened while the node was starting is acted on right away.
    let (mut stats_rx, mut status_rx) = state.tor_manager.restart_watch();
    stats_rx.mark_changed();

    while wait_for_tor_restart_ready(&mut stats_rx, &mut status_rx, &mut last_restarts)
        .await
        .is_ok()
    {
        info!(target: LOG_TARGET_APP_LOGIC, "Tor was restarted, restarting the local node to re-register its onion service");
        let tor_control_port = match state.tor_manager.get_control_port().await {
            Ok(port) => port,
            Err(e) => {
                error!(target: LOG_TARGET_APP_LOGIC, "Could not read the Tor control port, not restarting the node: {e}");
                continue;
            }
        };
        let tor_cookie_path = state.tor_manager.get_control_cookie_path().await;
        if let Err(e) = state
            .node_manager
            .restart_local_node_for_tor(
                node_data_dir.clone(),
                config_dir.clone(),
                log_dir.clone(),
                tor_control_port,
                tor_cookie_path,
            )
            .await
        {
            error!(target: LOG_TARGET_APP_LOGIC, "Failed to restart the local node after a Tor restart: {e}");
        }
    }
}

async fn wait_node_synced_with_progress(app_handle: tauri::AppHandle) -> Result<(), anyhow::Error> {
    let (progress_params_tx, mut progress_params_rx) =
        watch::channel(HashMap::<String, String>::new());
    let (progress_percentage_tx, progress_percentage_rx) = watch::channel(0f64);
    let mut shutdown_signal = TasksTrackers::current().node_phase.get_signal().await;

    let progress_handle = TasksTrackers::current()
            .node_phase
            .get_task_tracker()
            .await
            .spawn(async move {
                loop {
                    tokio::select! {
                        _ = progress_params_rx.changed() => {
                            let progress_params = progress_params_rx.borrow().clone();
                            let percentage = *progress_percentage_rx.borrow();
                            if let Some(step) = progress_params.get("step").cloned() {
                                EventsEmitter::emit_background_node_sync_update(progress_params.clone()).await;
                                if step == "Done" || (step == "Block" && percentage == 1.0) {
                                    break;
                                }
                            }
                        },
                        _ = shutdown_signal.wait() => {
                            break;
                        }
                    }
                }
            });

    let state = app_handle.state::<UniverseAppState>();
    let _unused = state
        .node_manager
        .wait_synced(&progress_params_tx, &progress_percentage_tx)
        .await
        .err();
    progress_handle.abort();
    let _unused = progress_handle.await;

    Ok(())
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use std::future::ready;

    #[tokio::test]
    async fn test_readiness_exhausted_node_setup_retries_returns_final_error() {
        let mut attempts = 0;
        let result = retry_node_setup(
            || {
                attempts += 1;
                ready(Ok(Err(NodeManagerError::UnknownError(anyhow::anyhow!(
                    "attempt {attempts}"
                )))))
            },
            async { panic!("unexpected cleanup") },
        )
        .await;
        assert_eq!(attempts, 2);
        assert_eq!(
            result.unwrap_err().to_string(),
            "Node failed with an unknown error: attempt 2"
        );
    }

    #[tokio::test]
    async fn test_readiness_final_exit_code_does_not_trigger_cleanup() {
        let mut errors = [
            NodeManagerError::ExitCode(1),
            NodeManagerError::ExitCode(114),
        ]
        .into_iter();
        let result = retry_node_setup(|| ready(Ok(Err(errors.next().unwrap()))), async {
            panic!("no retry left for cleanup")
        })
        .await;
        assert!(matches!(
            result.unwrap_err().downcast::<NodeManagerError>(),
            Ok(NodeManagerError::ExitCode(114))
        ));
    }

    #[tokio::test]
    async fn test_readiness_node_setup_cleanup_error_does_not_retry() {
        let mut attempts = 0;
        let result = retry_node_setup(
            || {
                attempts += 1;
                ready(Ok(Err(NodeManagerError::ExitCode(114))))
            },
            async { Err(anyhow::anyhow!("cleanup failed")) },
        )
        .await;
        assert_eq!(attempts, 1);
        assert_eq!(result.unwrap_err().to_string(), "cleanup failed");
    }

    #[tokio::test]
    async fn test_readiness_node_setup_success_does_not_retry() {
        let mut attempts = 0;
        retry_node_setup(
            || {
                attempts += 1;
                ready(Ok(Ok(())))
            },
            async { panic!("unexpected cleanup") },
        )
        .await
        .unwrap();
        assert_eq!(attempts, 1);
    }
}
