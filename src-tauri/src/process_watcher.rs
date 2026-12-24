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

use crate::binaries::{Binaries, BinaryResolver};
use crate::process_adapter::{
    HandleUnhealthyResult, ProcessInstanceTrait, ensure_binary_permissions,
};
use crate::process_adapter::{HealthStatus, ProcessAdapter, StatusMonitor};
use crate::{LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES};
use futures_util::future::FusedFuture;
use log::{error, info, warn};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tari_shutdown::{Shutdown, ShutdownSignal};
use tokio::task::JoinHandle;

use crate::configs::config_core::ConfigCore;
use crate::configs::trait_config::ConfigImpl;
use tokio::select;
use tokio::sync::watch;
use tokio::time::sleep;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_util::task::TaskTracker;

#[derive(Debug, Clone, Default)]
pub(crate) struct ProcessWatcherStats {
    pub current_uptime: Duration,
    pub total_health_checks: u64,
    pub num_warnings: u64,
    pub num_failures: u64,
    pub num_restarts: u64,
    pub max_health_check_duration: Duration,
    pub total_health_check_duration: Duration,
    pub last_failure_reason: String,
    /// The process has reported `Healthy` since it was last (re)started. The
    /// startup grace period only covers a process that has not come up yet;
    /// one that came up and then wedged is restarted without waiting it out.
    pub healthy_since_start: bool,
    /// Latest exact health result for the current child, cleared while probing or restarting.
    pub current_health: Option<HealthStatus>,
}

pub struct ProcessWatcher<TAdapter: ProcessAdapter> {
    pub adapter: TAdapter,
    watcher_task: Option<JoinHandle<Result<i32, anyhow::Error>>>,
    internal_shutdown: Shutdown,
    pub poll_time: tokio::time::Duration,
    /// Steady-state health probes normally finish before the next poll.
    pub health_timeout: tokio::time::Duration,
    /// Optional faster polling until the current child first reports Healthy.
    pub startup_poll_time: Option<tokio::time::Duration>,
    pub expected_startup_time: tokio::time::Duration,
    pub(crate) status_monitor: Option<TAdapter::StatusMonitor>,
    pub stop_on_exit_codes: Vec<i32>,
    stats_broadcast: watch::Sender<ProcessWatcherStats>,
    is_first_start: Arc<AtomicBool>,
}

impl<TAdapter: ProcessAdapter> ProcessWatcher<TAdapter> {
    pub fn new(adapter: TAdapter, stats_broadcast: watch::Sender<ProcessWatcherStats>) -> Self {
        Self {
            adapter,
            watcher_task: None,
            internal_shutdown: Shutdown::new(),
            poll_time: tokio::time::Duration::from_secs(5),
            health_timeout: tokio::time::Duration::from_secs(4),
            startup_poll_time: None,
            expected_startup_time: tokio::time::Duration::from_secs(20),
            status_monitor: None,
            stop_on_exit_codes: Vec::new(),
            stats_broadcast,
            is_first_start: Arc::new(AtomicBool::new(true)),
        }
    }
}

impl<TAdapter: ProcessAdapter> ProcessWatcher<TAdapter> {
    pub async fn kill_previous_instances(
        &mut self,
        base_path: PathBuf,
        binary_path: &Path,
    ) -> Result<(), anyhow::Error> {
        self.adapter
            .kill_previous_instances(base_path, binary_path)
            .await?;
        Ok(())
    }

    pub async fn start(
        &mut self,
        base_path: PathBuf,
        config_path: PathBuf,
        log_path: PathBuf,
        binary: Binaries,
        global_shutdown_signal: ShutdownSignal,
        task_tracker: TaskTracker,
    ) -> Result<(), anyhow::Error> {
        if global_shutdown_signal.is_terminated() || global_shutdown_signal.is_triggered() {
            return Ok(());
        }

        let name = self.adapter.name().to_string();
        if self.watcher_task.is_some() {
            warn!(target: LOG_TARGET_APP_LOGIC, "Tried to start process watcher for {name} twice");
            self.stop().await?;
        }
        info!(target: LOG_TARGET_APP_LOGIC, "Starting process watcher for {name}");
        let binary_path = BinaryResolver::current().get_binary_path(binary).await?;
        // Fail here, before the watcher task is spawned, so the caller sees the error.
        ensure_binary_permissions(&name, &binary_path).await?;
        self.kill_previous_instances(base_path.clone(), &binary_path)
            .await?;

        self.stats_broadcast
            .send_replace(ProcessWatcherStats::default());
        self.internal_shutdown = Shutdown::new();
        let mut inner_shutdown = self.internal_shutdown.to_signal();

        let poll_time = self.poll_time;
        let health_timeout = self.health_timeout;
        let startup_poll_time = self.startup_poll_time;

        let mut data_dir_path = base_path.clone();
        if self.adapter.name() == "local_minotari_node"
            && let Some(custom_path) = ConfigCore::content().await.node_data_directory().clone()
        {
            data_dir_path = custom_path;
        }

        info!(target: LOG_TARGET_APP_LOGIC, "Using {binary_path:?} for {name}");
        let first_start = self
            .is_first_start
            .load(std::sync::atomic::Ordering::SeqCst);
        let (mut child, status_monitor) = self.adapter.spawn(
            data_dir_path,
            config_path,
            log_path,
            binary_path,
            first_start,
        )?;
        if first_start {
            self.is_first_start
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
        let status_monitor2 = status_monitor.clone();
        self.status_monitor = Some(status_monitor);

        let expected_startup_time = self.expected_startup_time;
        let mut global_shutdown_signal: ShutdownSignal = global_shutdown_signal.clone();
        let task_tracker = task_tracker.clone();
        let stop_on_exit_codes = self.stop_on_exit_codes.clone();
        let stats_broadcast = self.stats_broadcast.clone();
        self.watcher_task = Some(task_tracker.clone().spawn(async move {
            child.start(task_tracker.clone()).await?;
            let mut uptime = Instant::now();
            let mut stats = ProcessWatcherStats::default();
            // sleep(Duration::from_secs(10)).await;
            info!(target: LOG_TARGET_APP_LOGIC, "Starting process watcher for {name}");
            let mut watch_timer = tokio::time::interval(poll_time);
            watch_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut warning_count = 0;
            let mut duration_since_last_healthy_status = Duration::from_secs(0);
            // read events such as stdout
            loop {
                let unhealthy_timer = Instant::now();
                select! {
                      _ = inner_shutdown.wait() => {
                          return child.stop().await;

                      },
                      _ = global_shutdown_signal.wait() => {
                          return child.stop().await;
                      }
                      _ = watch_timer.tick() => {
                        stats.current_health = None;
                        stats_broadcast.send_replace(stats.clone());
                        let status_monitor3 = status_monitor2.clone();

                        if let Some(exit_code) = do_health_check(
                            &mut child,
                            status_monitor3,
                            name.clone(),
                            &mut uptime,
                            &mut duration_since_last_healthy_status,
                            unhealthy_timer,
                            expected_startup_time,
                            health_timeout,
                            global_shutdown_signal.clone(),
                            task_tracker.clone(),
                            inner_shutdown.clone(),
                            &mut warning_count,
                            &stop_on_exit_codes,
                            &mut stats
                        ).await? {
                            return Ok(exit_code);
                        }
                    },

                }
                stats_broadcast.send_replace(stats.clone());
                let delay = next_poll_time(poll_time, startup_poll_time, stats.healthy_since_start);
                if delay != poll_time {
                    // Override only the next tick so steady probes keep their start-to-start cadence.
                    watch_timer.reset_after(delay);
                }
            }
        }));
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        if let Some(task) = self.watcher_task.as_ref() {
            !task.is_finished()
        } else {
            false
        }
    }

    #[allow(dead_code)]
    pub fn is_pid_file_exists(&self, base_path: PathBuf) -> bool {
        self.adapter.pid_file_exisits(base_path)
    }

    #[cfg(test)]
    pub(crate) fn set_test_task(&mut self, task: JoinHandle<Result<i32, anyhow::Error>>) {
        if let Some(previous) = self.watcher_task.replace(task) {
            previous.abort();
        }
    }

    pub fn ensure_running(&self) -> Result<(), anyhow::Error> {
        anyhow::ensure!(
            self.is_running(),
            "Process watcher is missing or has finished"
        );
        Ok(())
    }

    pub(crate) async fn running_health(&mut self) -> Result<Option<HealthStatus>, anyhow::Error> {
        if let Err(error) = self.ensure_running() {
            // Collect the failed task here so its error can't abort the next start.
            self.stop().await?;
            return Err(error);
        }
        Ok(self.stats_broadcast.borrow().current_health.clone())
    }

    pub async fn stop(&mut self) -> Result<i32, anyhow::Error> {
        info!(target: LOG_TARGET_APP_LOGIC, "Stopping process watcher for {}", self.adapter.name());
        self.internal_shutdown.trigger();
        if let Some(task) = self.watcher_task.take() {
            let exit_code = task.await??;
            self.watcher_task = None;
            return Ok(exit_code);
        }
        Ok(0)
    }
}

fn next_poll_time(
    poll_time: Duration,
    startup_poll_time: Option<Duration>,
    healthy_since_start: bool,
) -> Duration {
    if healthy_since_start {
        poll_time
    } else {
        startup_poll_time.unwrap_or(poll_time)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn do_health_check<
    TStatusMonitor: StatusMonitor,
    TProcessInstance: ProcessInstanceTrait,
>(
    child: &mut TProcessInstance,
    status_monitor3: TStatusMonitor,
    name: String,
    uptime: &mut Instant,
    duration_since_last_healthy_status: &mut Duration,
    unhealthy_timer: Instant,
    expected_startup_time: Duration,
    health_timeout: Duration,
    global_shutdown_signal: ShutdownSignal,
    task_tracker: TaskTracker,
    inner_shutdown: ShutdownSignal,
    warning_count: &mut u32,
    stop_on_exit_codes: &[i32],
    stats: &mut ProcessWatcherStats,
) -> Result<Option<i32>, anyhow::Error> {
    let mut is_healthy = false;
    let mut is_initializing = false;
    let mut ping_failed = false;

    stats.current_health = None;
    stats.total_health_checks += 1;
    let health_timer = Instant::now();
    if child.ping() {
        let mut inner_shutdown2 = inner_shutdown.clone();
        let mut app_shutdown2 = global_shutdown_signal.clone();
        let current_uptime = uptime.elapsed();

        let (current_status, reason) = match select! {
            biased;
            _ = inner_shutdown2.wait() => return Ok(None),
            _ = app_shutdown2.wait() => return Ok(None),
            r = status_monitor3.check_health(current_uptime, health_timeout) => r,
        } {
            HealthStatus::WarningWithReason(r) => (HealthStatus::Warning, r),
            HealthStatus::UnhealthyWithReason(r) => (HealthStatus::Unhealthy, r),
            other => (other, String::new()),
        };
        stats.last_failure_reason = reason;
        stats.current_health = Some(current_status.clone());

        match current_status {
            HealthStatus::Healthy => {
                *warning_count = 0;
                is_healthy = true;
                stats.healthy_since_start = true;
            }
            HealthStatus::Initializing => {
                // An initializing process (e.g. xmrig building the RandomX
                // dataset) must NOT be restarted — a restart begins the
                // initialization from scratch, forever. Adapters degrade
                // Initializing to Unhealthy when it exceeds their cap.
                *warning_count = 0;
                is_healthy = false;
                is_initializing = true;
            }
            HealthStatus::Warning => {
                stats.num_warnings += 1;
                *warning_count += 1;
                // TODO(testing): When warning_count > 10, is_healthy stays false (triggers restart).
                // Next 10 warnings are then "healthy" again, creating restart cycles.
                // Clarify if this is intended behavior. See TESTING_ISSUES.md.
                if *warning_count > 10 {
                    error!(target: LOG_TARGET_STATUSES, "{name} is not healthy. Health check returned warning");
                    *warning_count = 0;
                } else {
                    is_healthy = true;
                }
            }
            HealthStatus::Unhealthy => {
                warn!(target: LOG_TARGET_STATUSES, "{name} is not healthy. Health check returned false");
            }
            _ => {}
        }
    } else {
        ping_failed = true;
    }
    let health_check_duration = health_timer.elapsed();
    if health_check_duration > stats.max_health_check_duration {
        stats.max_health_check_duration = health_check_duration;
    }

    stats.total_health_check_duration += health_check_duration;

    if !is_healthy
        && !is_initializing
        && !child.is_shutdown_triggered()
        && !global_shutdown_signal.is_triggered()
        && !inner_shutdown.is_triggered()
        && let Some(exit_code) = handle_unhealthy_restart(
            child,
            status_monitor3,
            &name,
            uptime,
            duration_since_last_healthy_status,
            unhealthy_timer,
            expected_startup_time,
            ping_failed,
            task_tracker,
            global_shutdown_signal.clone(),
            inner_shutdown.clone(),
            stop_on_exit_codes,
            stats,
        )
        .await?
    {
        return Ok(Some(exit_code));
    }

    if is_healthy {
        // Reset the duration once we have a healthy status
        *duration_since_last_healthy_status = Duration::from_secs(0);
    }

    stats.current_uptime = uptime.elapsed();

    Ok(None)
}

#[allow(clippy::too_many_arguments)]
async fn handle_unhealthy_restart<
    TStatusMonitor: StatusMonitor,
    TProcessInstance: ProcessInstanceTrait,
>(
    child: &mut TProcessInstance,
    status_monitor: TStatusMonitor,
    name: &str,
    uptime: &mut Instant,
    duration_since_last_healthy_status: &mut Duration,
    unhealthy_timer: Instant,
    expected_startup_time: Duration,
    ping_failed: bool,
    task_tracker: TaskTracker,
    global_shutdown_signal: ShutdownSignal,
    inner_shutdown: ShutdownSignal,
    stop_on_exit_codes: &[i32],
    stats: &mut ProcessWatcherStats,
) -> Result<Option<i32>, anyhow::Error> {
    stats.num_failures += 1;
    if uptime.elapsed() < expected_startup_time && !ping_failed && !stats.healthy_since_start {
        warn!(target: LOG_TARGET_STATUSES, "{name} is not healthy. Waiting for startup time to elapse");
    } else {
        let mut child_exit_code = 1;
        match child.stop().await {
            Ok(exit_code) => {
                child_exit_code = exit_code;
                if exit_code != 0 {
                    if stop_on_exit_codes.contains(&exit_code) {
                        return Ok(Some(exit_code));
                    }
                    warn!(target: LOG_TARGET_STATUSES, "{name} exited with error code: {exit_code}, restarting because it is not a listed exit code to list for");
                } else {
                    info!(target: LOG_TARGET_STATUSES, "{name} exited successfully");
                }
            }
            Err(e) => {
                error!(target: LOG_TARGET_STATUSES, "{name} exited with error: {e}");
            }
        }

        // Restart dead app
        sleep(Duration::from_secs(1)).await;
        warn!(target: LOG_TARGET_STATUSES, "Restarting {name} after health check failure");
        *uptime = Instant::now();
        stats.healthy_since_start = false;
        stats.current_health = None;
        stats.num_restarts += 1;
        // Adapters reach back into their manager from here, and a manager lock is usually already
        // held by whoever triggered the shutdown (stopping or switching miners). Race the call
        // against the shutdown signals, exactly like check_health above, so a shutting down watcher
        // can never park on a lock its own stopper is waiting on.
        let mut inner_shutdown2 = inner_shutdown.clone();
        let mut app_shutdown2 = global_shutdown_signal.clone();
        let handle_unhealthy_result = select! {
            r = status_monitor.handle_unhealthy(*duration_since_last_healthy_status) => r,
            // Report the child's own exit code rather than a synthetic failure: callers surface it
            // as the process exit code, and a shutdown must not mask why the child actually died.
            _ = inner_shutdown2.wait() => return Ok(Some(child_exit_code)),
            _ = app_shutdown2.wait() => return Ok(Some(child_exit_code)),
        };

        match handle_unhealthy_result {
            Ok(HandleUnhealthyResult::Continue) => {
                info!(target: LOG_TARGET_STATUSES, "Continuing after unhealthy state for {name}");
            }
            Ok(HandleUnhealthyResult::Stop) => {
                info!(target: LOG_TARGET_STATUSES, "Stopping watcher after unhealthy state for {name}");
                return Ok(Some(1));
            }
            Err(e) => {
                error!(target: LOG_TARGET_STATUSES, "Error handling unhealthy state for {name}: {e}");
            }
        }
        child.start(task_tracker).await?;
        // Wait for a bit before checking health again
        // sleep(Duration::from_secs(10)).await;

        // We are adding unhealthy_timer.elapsed() to the duration since last healthy status instead of health_timer.elapsed()
        // because we get there by watcher tick and we want to measure the time since the last healthy status
        // Time between line executions may be around 10 seconds
        // health_timer.elapsed() is resolves to around 1 second
        // unhealthy_timer.elapsed() resolves to around 10 seconds
        *duration_since_last_healthy_status += unhealthy_timer.elapsed();
    }
    Ok(None)
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    use crate::mm_proxy_adapter::MergeMiningProxyAdapter;

    #[test]
    fn test_startup_poll_cadence_returns_to_steady_state_after_health() {
        let steady = Duration::from_secs(30);
        let startup = Duration::from_secs(1);
        assert_eq!(next_poll_time(steady, Some(startup), false), startup);
        assert_eq!(next_poll_time(steady, Some(startup), true), steady);
        assert_eq!(next_poll_time(steady, None, false), steady);
    }

    #[tokio::test]
    async fn test_readiness_collects_failed_task_before_retry() {
        let (tx, _) = watch::channel(ProcessWatcherStats::default());
        let mut watcher = ProcessWatcher::new(MergeMiningProxyAdapter::new(), tx);
        watcher.set_test_task(tokio::spawn(async { anyhow::bail!("child failed") }));
        while watcher.is_running() {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            watcher.running_health().await.unwrap_err().to_string(),
            "child failed"
        );
        assert!(watcher.watcher_task.is_none());
    }

    #[tokio::test]
    async fn test_readiness_missing_watcher_returns_error() {
        let (tx, _) = watch::channel(ProcessWatcherStats::default());
        let watcher = ProcessWatcher::new(MergeMiningProxyAdapter::new(), tx);
        assert!(watcher.ensure_running().is_err());
    }
}
