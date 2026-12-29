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

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::anyhow;
use log::{info, warn};
use tari_common_types::tari_address::TariAddress;
use tari_shutdown::ShutdownSignal;
use tokio::sync::RwLock;
use tokio::time::{Instant, sleep, sleep_until};

use crate::mm_proxy_adapter::{MergeMiningProxyAdapter, MergeMiningProxyConfig};
use crate::port_allocator::PortAllocator;
use crate::process_adapter::{HealthStatus, StatusMonitor};
use crate::process_stats_collector::ProcessStatsCollectorBuilder;
use crate::process_watcher::ProcessWatcher;
use crate::tasks_tracker::TasksTrackers;
use crate::{LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES};

const MMPROXY_STARTUP_TIMEOUT: Duration = Duration::from_secs(90);
const MMPROXY_HEALTH_CHECK_TIMEOUT: Duration = Duration::from_secs(10);
const MMPROXY_POLL_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone)]
pub(crate) struct StartConfig {
    pub base_path: PathBuf,
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    pub tari_address: TariAddress,
    pub base_node_grpc_address: String,
    pub coinbase_extra: String,
    pub monero_nodes: Vec<String>,
    pub use_monero_fail: bool,
}

impl StartConfig {
    #[allow(dead_code)]
    fn override_by(&self, override_by: MergeMiningProxyConfig) -> Self {
        let cloned = self.clone();
        Self {
            base_node_grpc_address: override_by.base_node_grpc_address,
            coinbase_extra: override_by.coinbase_extra,
            tari_address: override_by.tari_address,
            use_monero_fail: override_by.use_monero_fail,
            monero_nodes: override_by.monero_nodes,
            ..cloned
        }
    }
}

pub struct MmProxyManager {
    watcher: Arc<RwLock<ProcessWatcher<MergeMiningProxyAdapter>>>,
    start_config: Arc<RwLock<Option<StartConfig>>>,
}

impl Clone for MmProxyManager {
    fn clone(&self) -> Self {
        Self {
            watcher: self.watcher.clone(),
            start_config: self.start_config.clone(),
        }
    }
}

impl MmProxyManager {
    pub fn new(stats_collector: &mut ProcessStatsCollectorBuilder) -> Self {
        let sidecar_adapter = MergeMiningProxyAdapter::new();
        let mut process_watcher =
            ProcessWatcher::new(sidecar_adapter, stats_collector.take_mm_proxy());
        process_watcher.health_timeout = Duration::from_secs(28);
        process_watcher.poll_time = Duration::from_secs(30);
        process_watcher.expected_startup_time = Duration::from_secs(120);

        Self {
            watcher: Arc::new(RwLock::new(process_watcher)),
            start_config: Arc::new(RwLock::new(None)),
        }
    }

    pub async fn start(&self, config: StartConfig) -> Result<(), anyhow::Error> {
        let shutdown_signal = TasksTrackers::current().cpu_mining_phase.get_signal().await;
        let task_tracker = TasksTrackers::current()
            .cpu_mining_phase
            .get_task_tracker()
            .await;

        let port = PortAllocator::new().assign_port_with_fallback();
        if port == 0 {
            return Err(anyhow!("Failed to allocate a free local port for mmproxy"));
        }

        let mut current_start_config = self.start_config.write().await;
        *current_start_config = Some(config.clone());
        let mut process_watcher = self.watcher.write().await;

        let new_config = MergeMiningProxyConfig {
            tari_address: config.tari_address.clone(),
            base_node_grpc_address: config.base_node_grpc_address.clone(),
            coinbase_extra: config.coinbase_extra.clone(),
            port,
            monero_nodes: config.monero_nodes.clone(),
            use_monero_fail: config.use_monero_fail,
        };
        process_watcher.adapter.config = Some(new_config);
        info!(target: LOG_TARGET_APP_LOGIC, "Starting mmproxy");
        process_watcher
            .start(
                config.base_path,
                config.config_path,
                config.log_path,
                crate::binaries::Binaries::MergeMiningProxy,
                shutdown_signal,
                task_tracker,
            )
            .await?;

        Ok(())
    }

    pub async fn wait_ready(&self) -> Result<(), anyhow::Error> {
        let shutdown_signal = TasksTrackers::current().cpu_mining_phase.get_signal().await;
        self.wait_ready_until(MMPROXY_STARTUP_TIMEOUT, shutdown_signal)
            .await
    }

    async fn wait_ready_until(
        &self,
        startup_timeout: Duration,
        mut shutdown_signal: ShutdownSignal,
    ) -> Result<(), anyhow::Error> {
        let start_time = Instant::now();
        let deadline = start_time + startup_timeout;
        let mut attempt: u32 = 0;

        loop {
            let (is_running, status_monitor) = {
                let lock = self.watcher.read().await;
                (lock.is_running(), lock.status_monitor.clone())
            };

            let Some(status) = status_monitor.filter(|_| is_running) else {
                return Err(anyhow!("MM proxy process is not running"));
            };

            let now = Instant::now();
            if now >= deadline {
                break;
            }

            attempt = attempt.saturating_add(1);
            let remaining = deadline.saturating_duration_since(now);
            let check_timeout = MMPROXY_HEALTH_CHECK_TIMEOUT.min(remaining);

            let health = tokio::select! {
                result = status.check_health(start_time.elapsed(), check_timeout) => result,
                _ = sleep_until(deadline) => break,
                _ = shutdown_signal.wait() => {
                    warn!(target: LOG_TARGET_STATUSES, "Shutdown signal received, stopping wait_ready for mmproxy");
                    return Ok(());
                }
            };

            if health == HealthStatus::Healthy {
                info!(target: LOG_TARGET_STATUSES, "MM proxy is healthy");
                return Ok(());
            }

            info!(
                target: LOG_TARGET_STATUSES,
                "Waiting for mmproxy to be healthy (attempt {attempt})..."
            );

            tokio::select! {
                _ = sleep(MMPROXY_POLL_INTERVAL) => {}
                _ = sleep_until(deadline) => break,
                _ = shutdown_signal.wait() => {
                    warn!(target: LOG_TARGET_STATUSES, "Shutdown signal received, stopping wait_ready for mmproxy");
                    return Ok(());
                }
            }
        }

        if let Err(err) = self.stop().await {
            warn!(target: LOG_TARGET_STATUSES, "Failed to stop mmproxy after startup timeout: {err}");
        }
        Err(anyhow!(
            "MM proxy did not start in {}sec",
            startup_timeout.as_secs()
        ))
    }

    pub async fn get_port(&self) -> u16 {
        let lock = self.watcher.read().await;
        lock.adapter
            .config
            .as_ref()
            .map(|c| c.port)
            .unwrap_or_default()
    }
    pub async fn get_monero_port(&self) -> Result<u16, anyhow::Error> {
        let lock = self.watcher.read().await;
        match lock.adapter.config.clone() {
            Some(config) => Ok(config.port),
            None => Err(anyhow!("MM proxy not started")),
        }
    }
    #[allow(dead_code)]
    pub async fn stop(&self) -> Result<(), anyhow::Error> {
        let mut process_watcher = self.watcher.write().await;
        process_watcher.stop().await?;
        Ok(())
    }
    #[allow(dead_code)]
    pub async fn is_running(&self) -> bool {
        let lock = self.watcher.read().await;
        lock.is_running()
    }
    #[allow(dead_code)]
    pub async fn is_pid_file_exists(&self, base_path: PathBuf) -> bool {
        let lock = self.watcher.read().await;
        lock.is_pid_file_exists(base_path)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;
    use tari_shutdown::Shutdown;

    use super::*;

    #[tokio::test]
    async fn mm_proxy_wait_ready_fails_fast_when_not_running_and_does_not_starve_stop() {
        let mut stats_builder = ProcessStatsCollectorBuilder::new();
        let manager = MmProxyManager::new(&mut stats_builder);

        let fast_fail =
            tokio::time::timeout(Duration::from_millis(250), manager.wait_ready()).await;
        assert!(
            fast_fail.is_ok(),
            "wait_ready slept instead of failing fast when mmproxy process is not running"
        );
        assert!(
            fast_fail.expect("completed within 250ms").is_err(),
            "wait_ready must return Err when mmproxy is not running"
        );

        // Verify wait_ready_until respects shutdown signal cleanly when triggered.
        let shutdown = Shutdown::new();
        let signal = shutdown.to_signal();
        shutdown.trigger();
        // Still fails fast when process is not running; verify stop() can acquire write lock immediately.
        assert!(
            manager
                .wait_ready_until(Duration::from_secs(5), signal)
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_millis(50), manager.stop())
            .await
            .expect("stop() must acquire write lock without starvation")
            .expect("stop() succeeds on idle watcher");
    }
}
