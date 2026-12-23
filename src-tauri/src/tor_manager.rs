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

use crate::process_adapter::ProcessAdapter;
use crate::process_stats_collector::ProcessStatsCollectorBuilder;
use crate::process_watcher::{ProcessWatcher, ProcessWatcherStats};
use crate::tasks_tracker::TasksTrackers;
use crate::tor_adapter::{TorAdapter, TorConfig};
use crate::tor_control_client::TorStatus;
use crate::{LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES};
use anyhow::anyhow;
use log::{error, info};
use std::time::Duration;
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{RwLock, watch};

const STARTUP_TIMEOUT: u64 = 180; // 3mins

pub(crate) struct TorManager {
    watcher: Arc<RwLock<ProcessWatcher<TorAdapter>>>,
    status_watch_rx: watch::Receiver<TorStatus>,
    stats_watch_rx: watch::Receiver<ProcessWatcherStats>,
}

impl Clone for TorManager {
    fn clone(&self) -> Self {
        Self {
            watcher: self.watcher.clone(),
            status_watch_rx: self.status_watch_rx.clone(),
            stats_watch_rx: self.stats_watch_rx.clone(),
        }
    }
}

impl TorManager {
    pub fn new(
        status_broadcast: watch::Sender<TorStatus>,
        stats_collector: &mut ProcessStatsCollectorBuilder,
    ) -> Self {
        let status_watch_rx = status_broadcast.subscribe();
        let adapter = TorAdapter::new(status_broadcast);
        let stats_broadcast = stats_collector.take_tor();
        let stats_watch_rx = stats_broadcast.subscribe();
        let mut process_watcher = ProcessWatcher::new(adapter, stats_broadcast);
        process_watcher.expected_startup_time = Duration::from_secs(STARTUP_TIMEOUT);
        process_watcher.health_timeout = Duration::from_secs(9);
        process_watcher.poll_time = Duration::from_secs(10);

        Self {
            watcher: Arc::new(RwLock::new(process_watcher)),
            status_watch_rx,
            stats_watch_rx,
        }
    }

    pub async fn ensure_started(
        &self,
        base_path: PathBuf,
        config_path: PathBuf,
        log_path: PathBuf,
    ) -> Result<(), anyhow::Error> {
        {
            let shutdown_signal = TasksTrackers::current().node_phase.get_signal().await;
            let task_tracker = TasksTrackers::current().node_phase.get_task_tracker().await;

            let mut process_watcher = self.watcher.write().await;

            process_watcher
                .adapter
                .load_or_create_config(config_path.clone())
                .await?;
            process_watcher
                .start(
                    base_path,
                    config_path,
                    log_path,
                    crate::binaries::Binaries::Tor,
                    shutdown_signal,
                    task_tracker,
                )
                .await?;
        }
        self.wait_ready().await?;
        Ok(())
    }

    pub async fn wait_ready(&self) -> Result<(), anyhow::Error> {
        let process_watcher = self.watcher.read().await;
        match process_watcher.wait_ready().await {
            Ok(_) => {
                drop(process_watcher);
            }
            Err(e) => {
                drop(process_watcher);
                let mut write_lock = self.watcher.write().await;
                let _exit_code = write_lock.stop().await?;

                return Err(e);
            }
        }

        // Ensure node is fully bootstrapped
        let mut shutdown_signal = TasksTrackers::current().node_phase.get_signal().await;
        let mut tor_status_watch_rx = self.status_watch_rx.clone();

        // One fixed deadline for the whole wait. A plain sleep() recreated each
        // iteration would restart on every status update (Tor emits one roughly
        // every poll), so the timeout would never actually fire while Tor keeps
        // reporting progress. sleep_until keeps pointing at the same instant.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(STARTUP_TIMEOUT);

        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    let err_msg = format!("Waiting for Tor to be ready timed out after {STARTUP_TIMEOUT}");
                    log::error!(target: LOG_TARGET_STATUSES, "{err_msg}");
                    if let Err(e) = self.watcher.write().await.stop().await {
                        log::warn!(target: LOG_TARGET_STATUSES, "Failed to stop Tor after the startup timeout: {e}");
                    }
                    return Err(anyhow!(err_msg))
                }
                _ = tor_status_watch_rx.changed() => {
                    let tor_status = *tor_status_watch_rx.borrow();
                    log::info!(target: LOG_TARGET_STATUSES, "Waiting for Tor bootstrap: {}%", tor_status.bootstrap_phase);
                    if is_ready(tor_status) {
                        break;
                    }
                }
                _ = shutdown_signal.wait() => {
                    log::warn!(target: LOG_TARGET_STATUSES, "Shutdown signal received, stopping wait_ready for Tor");
                    break;
                }
            };
        }

        Ok(())
    }

    /// Receivers for [`wait_for_tor_restart_ready`]: the Tor watcher stats (restart count) and
    /// Tor status.
    pub fn restart_watch(
        &self,
    ) -> (
        watch::Receiver<ProcessWatcherStats>,
        watch::Receiver<TorStatus>,
    ) {
        (self.stats_watch_rx.clone(), self.status_watch_rx.clone())
    }

    pub async fn get_tor_config(&self) -> TorConfig {
        self.watcher.read().await.adapter.get_tor_config()
    }

    pub async fn set_tor_config(&self, config: TorConfig) -> Result<TorConfig, anyhow::Error> {
        self.watcher
            .write()
            .await
            .adapter
            .set_tor_config(config)
            .await
    }

    pub async fn get_control_port(&self) -> Result<Option<u16>, anyhow::Error> {
        let process_watcher = self.watcher.read().await;
        Ok(process_watcher
            .status_monitor
            .as_ref()
            .map(|m| m.control_port))
    }

    pub async fn get_control_cookie_path(&self) -> Option<PathBuf> {
        self.watcher
            .read()
            .await
            .status_monitor
            .as_ref()
            .map(|m| m.cookie_path())
    }

    pub async fn get_entry_guards(&self) -> Result<Vec<String>, anyhow::Error> {
        self.watcher.read().await.adapter.get_entry_guards().await
    }

    pub async fn on_app_exit(&self) {
        match self
            .watcher
            .read()
            .await
            .adapter
            .ensure_no_hanging_processes_are_running()
            .await
        {
            Ok(_) => {
                info!(target: LOG_TARGET_APP_LOGIC, "TorManager::on_app_exit completed successfully");
            }
            Err(e) => {
                error!(target: LOG_TARGET_APP_LOGIC, "TorManager::on_app_exit failed: {}", e);
            }
        }
    }

    #[allow(dead_code)]
    pub async fn stop(&self) -> Result<i32, anyhow::Error> {
        let mut process_watcher = self.watcher.write().await;
        let exit_code = process_watcher.stop().await?;
        Ok(exit_code)
    }

    #[allow(dead_code)]
    pub async fn is_running(&self) -> bool {
        let process_watcher = self.watcher.read().await;
        process_watcher.is_running()
    }

    #[allow(dead_code)]
    pub async fn is_pid_file_exists(&self, base_path: PathBuf) -> bool {
        let lock = self.watcher.read().await;
        lock.is_pid_file_exists(base_path)
    }
}

fn is_ready(status: TorStatus) -> bool {
    status.is_bootstrapped && status.network_liveness && status.circuit_ok
}

/// Resolves once the Tor process watcher has restarted Tor (its restart count went up past
/// `last_restarts`) and the restarted Tor reports ready. The Tor monitor removes the old
/// `control_auth_cookie` before restarting (the rest of `tor-data` is kept), and a status only
/// arrives after authenticating with the cookie, so a ready status after the restart means the
/// fresh cookie is on disk. Statuses from before the
/// restart are ignored. If the restarted Tor never gets ready this keeps waiting (the watcher
/// restarts it again), it never resolves early. Errors only when a channel closes.
pub(crate) async fn wait_for_tor_restart_ready(
    stats_rx: &mut watch::Receiver<ProcessWatcherStats>,
    status_rx: &mut watch::Receiver<TorStatus>,
    last_restarts: &mut u64,
) -> Result<(), watch::error::RecvError> {
    let mut restarted = false;
    loop {
        tokio::select! {
            changed = stats_rx.changed() => {
                changed?;
                let restarts = stats_rx.borrow_and_update().num_restarts;
                // The count resets to zero when the watcher itself is started again.
                if restarts > *last_restarts {
                    restarted = true;
                    status_rx.mark_unchanged();
                }
                *last_restarts = restarts;
            }
            changed = status_rx.changed(), if restarted => {
                changed?;
                if is_ready(*status_rx.borrow_and_update()) {
                    return Ok(());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOT_RESOLVED: Duration = Duration::from_millis(100);

    fn ready() -> TorStatus {
        TorStatus {
            bootstrap_phase: 100,
            is_bootstrapped: true,
            network_liveness: true,
            circuit_ok: true,
        }
    }

    fn restarts(num_restarts: u64) -> ProcessWatcherStats {
        ProcessWatcherStats {
            num_restarts,
            ..Default::default()
        }
    }

    struct Channels {
        stats_tx: watch::Sender<ProcessWatcherStats>,
        stats_rx: watch::Receiver<ProcessWatcherStats>,
        status_tx: watch::Sender<TorStatus>,
        status_rx: watch::Receiver<TorStatus>,
    }

    fn channels() -> Channels {
        let (stats_tx, stats_rx) = watch::channel(ProcessWatcherStats::default());
        let (status_tx, status_rx) = watch::channel(TorStatus::default());
        Channels {
            stats_tx,
            stats_rx,
            status_tx,
            status_rx,
        }
    }

    #[tokio::test]
    async fn test_wait_for_tor_restart_ready_after_restart_and_ready_status_resolves() {
        let mut c = channels();
        let mut last = 0;
        c.stats_tx.send_replace(restarts(1));
        let wait = wait_for_tor_restart_ready(&mut c.stats_rx, &mut c.status_rx, &mut last);
        let send = async {
            tokio::task::yield_now().await;
            c.status_tx.send_replace(ready());
        };
        let (resolved, ()) = tokio::join!(tokio::time::timeout(NOT_RESOLVED, wait), send);
        assert!(
            resolved
                .expect("must resolve once restarted Tor is ready")
                .is_ok()
        );
        assert_eq!(last, 1);
    }

    #[tokio::test]
    async fn test_wait_for_tor_restart_ready_ready_status_without_restart_does_not_resolve() {
        let mut c = channels();
        let mut last = 0;
        c.stats_tx.send_replace(restarts(0));
        c.status_tx.send_replace(ready());
        let wait = wait_for_tor_restart_ready(&mut c.stats_rx, &mut c.status_rx, &mut last);
        assert!(tokio::time::timeout(NOT_RESOLVED, wait).await.is_err());
    }

    #[tokio::test]
    async fn test_wait_for_tor_restart_ready_stale_ready_status_from_before_restart_is_ignored() {
        let mut c = channels();
        let mut last = 0;
        // Ready status reported by the old Tor, then the watcher restarts it.
        c.status_tx.send_replace(ready());
        c.stats_tx.send_replace(restarts(1));
        let wait = wait_for_tor_restart_ready(&mut c.stats_rx, &mut c.status_rx, &mut last);
        assert!(tokio::time::timeout(NOT_RESOLVED, wait).await.is_err());
    }

    #[tokio::test]
    async fn test_wait_for_tor_restart_ready_restarted_tor_not_ready_does_not_resolve() {
        let mut c = channels();
        let mut last = 0;
        c.stats_tx.send_replace(restarts(1));
        let wait = wait_for_tor_restart_ready(&mut c.stats_rx, &mut c.status_rx, &mut last);
        let send = async {
            tokio::task::yield_now().await;
            c.status_tx.send_replace(TorStatus {
                bootstrap_phase: 50,
                is_bootstrapped: false,
                network_liveness: true,
                circuit_ok: false,
            });
        };
        let (resolved, ()) = tokio::join!(tokio::time::timeout(NOT_RESOLVED, wait), send);
        assert!(resolved.is_err());
    }

    #[tokio::test]
    async fn test_wait_for_tor_restart_ready_counter_reset_then_restart_resolves() {
        let mut c = channels();
        // A fresh Tor watcher starts counting from zero again.
        let mut last = 3;
        c.stats_tx.send_replace(restarts(0));
        let wait = wait_for_tor_restart_ready(&mut c.stats_rx, &mut c.status_rx, &mut last);
        let send = async {
            tokio::task::yield_now().await;
            c.stats_tx.send_replace(restarts(1));
            tokio::task::yield_now().await;
            c.status_tx.send_replace(ready());
        };
        let (resolved, ()) = tokio::join!(tokio::time::timeout(NOT_RESOLVED, wait), send);
        assert!(
            resolved
                .expect("must resolve after the reset counter moves")
                .is_ok()
        );
        assert_eq!(last, 1);
    }

    #[tokio::test]
    async fn test_wait_for_tor_restart_ready_closed_channel_returns_error() {
        let mut c = channels();
        let mut last = 0;
        drop(c.stats_tx);
        let wait = wait_for_tor_restart_ready(&mut c.stats_rx, &mut c.status_rx, &mut last);
        assert!(
            tokio::time::timeout(NOT_RESOLVED, wait)
                .await
                .expect("closed channel must end the wait")
                .is_err()
        );
    }
}
