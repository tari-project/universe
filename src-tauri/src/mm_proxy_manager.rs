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
use log::info;
use tari_common_types::tari_address::TariAddress;
use tari_shutdown::ShutdownSignal;
use tokio::sync::RwLock;

use crate::mm_proxy_adapter::{MergeMiningProxyAdapter, MergeMiningProxyConfig};
use crate::port_allocator::PortAllocator;
use crate::process_adapter::HealthStatus;
use crate::process_stats_collector::ProcessStatsCollectorBuilder;
use crate::process_watcher::ProcessWatcher;
use crate::tasks_tracker::TasksTrackers;
use crate::{LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES};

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
        process_watcher.health_timeout = std::time::Duration::from_secs(28);
        process_watcher.poll_time = std::time::Duration::from_secs(30);
        process_watcher.startup_poll_time = Some(Duration::from_secs(1));
        process_watcher.expected_startup_time = std::time::Duration::from_secs(120);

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

        let mut current_start_config = self.start_config.write().await;
        *current_start_config = Some(config.clone());
        let mut process_watcher = self.watcher.write().await;

        let new_config = MergeMiningProxyConfig {
            tari_address: config.tari_address.clone(),
            base_node_grpc_address: config.base_node_grpc_address.clone(),
            coinbase_extra: config.coinbase_extra.clone(),
            port: PortAllocator::new().assign_port_with_fallback(),
            monero_nodes: config.monero_nodes.clone(),
            use_monero_fail: config.use_monero_fail,
        };
        process_watcher.adapter.config = Some(new_config.clone());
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
        let shutdown = TasksTrackers::current().cpu_mining_phase.get_signal().await;
        self.wait_ready_with_shutdown(shutdown).await
    }

    async fn wait_ready_with_shutdown(
        &self,
        mut shutdown: ShutdownSignal,
    ) -> Result<(), anyhow::Error> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        loop {
            {
                let mut watcher = tokio::select! {
                    biased;
                    _ = shutdown.wait() => return Ok(()),
                    _ = tokio::time::sleep_until(deadline) => return Err(anyhow!("MM proxy did not start in 90sec")),
                    watcher = self.watcher.write() => watcher,
                };
                if shutdown.is_triggered() {
                    return Ok(());
                }
                if watcher.running_health().await? == Some(HealthStatus::Healthy) {
                    info!(target: LOG_TARGET_STATUSES, "MM proxy is healthy");
                    return Ok(());
                }
            }
            tokio::select! {
                biased;
                _ = shutdown.wait() => return Ok(()),
                _ = tokio::time::sleep_until(deadline) => return Err(anyhow!("MM proxy did not start in 90sec")),
                _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
        }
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
    use super::*;
    use crate::process_watcher::ProcessWatcherStats;
    use tari_shutdown::Shutdown;
    use tokio::sync::watch;

    #[tokio::test]
    async fn test_readiness_missing_proxy_watcher_fails_promptly() {
        let manager = MmProxyManager::new(&mut ProcessStatsCollectorBuilder::new());
        let result = tokio::time::timeout(Duration::from_millis(100), manager.wait_ready())
            .await
            .expect("missing watcher must fail promptly");
        assert!(result.is_err());
    }

    fn manager(health: Option<HealthStatus>) -> MmProxyManager {
        let (stats, _) = watch::channel(ProcessWatcherStats {
            current_health: health,
            healthy_since_start: true,
            ..Default::default()
        });
        let mut watcher = ProcessWatcher::new(MergeMiningProxyAdapter::new(), stats);
        watcher.set_test_task(tokio::spawn(std::future::pending()));
        MmProxyManager {
            watcher: Arc::new(RwLock::new(watcher)),
            start_config: Arc::new(RwLock::new(None)),
        }
    }

    #[tokio::test]
    async fn test_readiness_proxy_exact_healthy_succeeds_without_monitor_rpc() {
        let manager = manager(Some(HealthStatus::Healthy));
        let shutdown = Shutdown::new();
        manager
            .wait_ready_with_shutdown(shutdown.to_signal())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn test_readiness_proxy_nonhealthy_and_stale_status_waits() {
        for health in [
            None,
            Some(HealthStatus::Warning),
            Some(HealthStatus::Initializing),
            Some(HealthStatus::Unhealthy),
        ] {
            let manager = manager(health);
            let shutdown = Shutdown::new();
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(20),
                    manager.wait_ready_with_shutdown(shutdown.to_signal())
                )
                .await
                .is_err()
            );
        }
    }

    #[tokio::test]
    async fn test_readiness_proxy_finished_watcher_rejects_healthy() {
        let manager = manager(Some(HealthStatus::Healthy));
        manager
            .watcher
            .write()
            .await
            .set_test_task(tokio::spawn(async { Ok(114) }));
        while manager.is_running().await {
            tokio::task::yield_now().await;
        }
        let shutdown = Shutdown::new();
        manager
            .wait_ready_with_shutdown(shutdown.to_signal())
            .await
            .unwrap_err();
    }

    #[tokio::test]
    async fn test_readiness_proxy_shutdown_succeeds_without_watcher() {
        let manager = MmProxyManager::new(&mut ProcessStatsCollectorBuilder::new());
        let shutdown = Shutdown::new();
        shutdown.trigger();
        manager
            .wait_ready_with_shutdown(shutdown.to_signal())
            .await
            .unwrap();
    }
}
