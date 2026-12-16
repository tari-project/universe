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

use std::{collections::HashMap, sync::Arc};

use log::{debug, info, warn};
use tari_common_types::tari_address::TariAddress;
use tokio::{
    sync::{RwLock, mpsc},
    time::{Duration, Instant, interval},
};

use crate::{
    LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES,
    mining::pools::{
        PoolStatus,
        adapters::{PoolApiAdapter, PoolApiAdapters},
    },
    tasks_tracker::TaskTrackerUtil,
};

const ACTIVE_POLL_INTERVAL: Duration = Duration::from_secs(60);
const INACTIVE_POLL_INTERVAL: Duration = Duration::from_secs(300);
const INACTIVE_GRACE_PERIOD: Duration = Duration::from_secs(3600);

type PoolStatsCallback = Arc<dyn Fn(HashMap<String, PoolStatus>, PoolStatus) + Send + Sync>;

#[derive(Default)]
struct SharedPoolStatuses {
    active_mining_address: Option<String>,
    statuses: HashMap<String, PoolStatus>,
}

#[derive(Clone)]
struct TaskState {
    pub pool_adapter: PoolApiAdapters,
    pub cached_mining_address: String,
    pub tracking_duration: Duration,
    pub pool_statuses: Arc<RwLock<SharedPoolStatuses>>,
    pub is_mining_active: bool,
    pub pool_stats_event_callback: PoolStatsCallback,
}

impl TaskState {
    pub fn new(
        pool_adapter: PoolApiAdapters,
        cached_mining_address: String,
        pool_statuses: Arc<RwLock<SharedPoolStatuses>>,
        is_mining_active: bool,
        pool_stats_event_callback: PoolStatsCallback,
    ) -> Self {
        Self {
            pool_adapter,
            cached_mining_address,
            tracking_duration: Duration::ZERO,
            pool_statuses,
            is_mining_active,
            pool_stats_event_callback,
        }
    }
}

#[derive(Debug)]
pub enum PoolManagerThreadCommands {
    UpdateMiningAddress(String),
    UpdateMiningStatus(bool),
    UpdatePoolAdapter(PoolApiAdapters),
    Stop,
}

/// PoolManager provides centralized management of CPU/GPU mining pool status monitoring. <br/>
/// Key features:
/// - Periodic pool status updates with adaptive polling intervals
/// - 60-second intervals when mining is active
/// - 300-second intervals when mining is inactive
/// - 1-hour grace period after mining stops before task shuts down
/// - Automatic updates when pool or mining address configuration changes
/// - Integration with TasksTrackers for proper shutdown handling
pub struct PoolManager {
    pool_adapter: PoolApiAdapters,
    cached_mining_address: Option<String>,
    pool_stats: Arc<RwLock<SharedPoolStatuses>>,
    // Task tracking for periodic status updates
    task_thread: Option<tokio::task::JoinHandle<()>>,
    is_mining_active: bool,
    task_tracker: Arc<TaskTrackerUtil>,
    // Communication channels
    task_sender: Option<mpsc::UnboundedSender<PoolManagerThreadCommands>>,
    pool_stats_event_callback: PoolStatsCallback,
}

impl PoolManager {
    pub fn new(
        pool_adapter: PoolApiAdapters,
        task_tracker: Arc<TaskTrackerUtil>,
        callback: impl Fn(HashMap<String, PoolStatus>, PoolStatus) + Send + Sync + 'static,
    ) -> Self {
        Self {
            pool_adapter,
            cached_mining_address: None,
            pool_stats: Arc::new(RwLock::new(SharedPoolStatuses::default())),
            task_thread: None,
            is_mining_active: false,
            task_sender: None,
            task_tracker,
            pool_stats_event_callback: Arc::new(callback),
        }
    }

    fn cleanup_finished_task(&mut self) {
        let thread_finished = self
            .task_thread
            .as_ref()
            .is_some_and(tokio::task::JoinHandle::is_finished);
        let sender_closed = self
            .task_sender
            .as_ref()
            .is_some_and(mpsc::UnboundedSender::is_closed);
        if thread_finished || sender_closed {
            self.task_sender = None;
            self.task_thread = None;
        }
    }

    async fn ensure_active_address(&self, address: &str) {
        let mut guard = self.pool_stats.write().await;
        if guard.active_mining_address.is_none() {
            guard.active_mining_address = Some(address.to_string());
        }
    }

    async fn emit_cached_or_default_for_active_pool(&self) {
        let pool_name = self.pool_adapter.name().to_string();
        let (snapshot, current_status) = {
            let mut guard = self.pool_stats.write().await;
            let current = guard.statuses.entry(pool_name).or_default().clone();
            (guard.statuses.clone(), current)
        };
        (self.pool_stats_event_callback)(snapshot, current_status);
    }

    async fn record_pool_status(
        shared: &RwLock<SharedPoolStatuses>,
        callback: &PoolStatsCallback,
        pool_name: &str,
        requested_address: &str,
        status: PoolStatus,
    ) -> bool {
        let snapshot = {
            let mut guard = shared.write().await;
            if guard.active_mining_address.as_deref() != Some(requested_address) {
                debug!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Discarding stale pool status response for superseded mining address"
                );
                return false;
            }
            guard.statuses.insert(pool_name.to_string(), status.clone());
            guard.statuses.clone()
        };
        callback(snapshot, status);
        true
    }

    async fn fetch_and_record_current_pool_status(&self) -> bool {
        let Some(address) = self.cached_mining_address.clone() else {
            return false;
        };
        self.ensure_active_address(&address).await;
        match self.pool_adapter.request_pool_status(address.clone()).await {
            Ok(status) => {
                info!(target: LOG_TARGET_STATUSES, "Updated pool status: {status:?}");
                Self::record_pool_status(
                    &self.pool_stats,
                    &self.pool_stats_event_callback,
                    self.pool_adapter.name(),
                    &address,
                    status,
                )
                .await
            }
            Err(e) => {
                warn!(target: LOG_TARGET_STATUSES, "Failed to fetch pool status: {e}");
                false
            }
        }
    }

    pub async fn update_current_pool_status(&self) {
        let _updated = self.fetch_and_record_current_pool_status().await;
    }

    /// Load a new pool adapter configuration
    /// This does not start the periodic task or fetch the status, it only updates the adapter used
    /// for future requests. To start fetching status, call `spawn_periodic_pool_status_update_task`.
    /// ### Arguments
    /// * `adapter` - The new pool adapter configuration to use
    /// ### Note
    /// Added for cases when pool is disabled but we want to load the correct last adapter from config
    pub async fn load_pool_adapter(&mut self, adapter: PoolApiAdapters) {
        self.pool_adapter = adapter;
    }

    pub async fn handle_pool_change(&mut self, adapter: PoolApiAdapters) {
        info!(target: LOG_TARGET_APP_LOGIC, "Updated pool configuration to: {adapter:?}");
        self.pool_adapter = adapter.clone();
        self.cleanup_finished_task();

        if self.is_mining_active {
            if let Some(sender) = &self.task_sender {
                if sender
                    .send(PoolManagerThreadCommands::UpdatePoolAdapter(adapter))
                    .is_ok()
                {
                    self.emit_cached_or_default_for_active_pool().await;
                } else {
                    warn!(
                        target: LOG_TARGET_APP_LOGIC,
                        "Pool status task channel closed during pool switch; fetching directly"
                    );
                    self.stop_background_task();
                    if !self.fetch_and_record_current_pool_status().await {
                        self.emit_cached_or_default_for_active_pool().await;
                    }
                }
            } else if !self.fetch_and_record_current_pool_status().await {
                self.emit_cached_or_default_for_active_pool().await;
            } else {
                // Status fetched and emitted directly.
            }
        } else {
            self.stop_background_task();
            if !self.fetch_and_record_current_pool_status().await {
                self.emit_cached_or_default_for_active_pool().await;
            }
        }
    }

    // Handle the case when user changes the mining address in the settings
    // Should be triggered in InternalWallet side effects handler to keep up to date with the latest mining address
    pub async fn handle_new_mining_address(&mut self, mining_address: &TariAddress) {
        let mining_address = mining_address.to_base58();
        info!(target: LOG_TARGET_APP_LOGIC, "Updated mining address to: {mining_address}");

        let address_changed =
            self.cached_mining_address.as_deref() != Some(mining_address.as_str());
        self.cached_mining_address = Some(mining_address.clone());

        if address_changed {
            let pool_name = self.pool_adapter.name().to_string();
            let snapshot = {
                let mut guard = self.pool_stats.write().await;
                guard.active_mining_address = Some(mining_address.clone());
                guard.statuses.clear();
                guard.statuses.insert(pool_name, PoolStatus::default());
                guard.statuses.clone()
            };
            (self.pool_stats_event_callback)(snapshot, PoolStatus::default());
        }

        self.cleanup_finished_task();

        if self.is_mining_active {
            if let Some(sender) = &self.task_sender {
                if let Err(e) = sender.send(PoolManagerThreadCommands::UpdateMiningAddress(
                    mining_address,
                )) {
                    warn!(
                        target: LOG_TARGET_APP_LOGIC,
                        "Failed to send mining address update to task ({e}); fetching directly"
                    );
                    self.stop_background_task();
                    self.update_current_pool_status().await;
                }
            } else {
                self.update_current_pool_status().await;
            }
        } else {
            self.stop_background_task();
            self.update_current_pool_status().await;
        }
    }

    pub async fn toggle_mining_active(&mut self, is_active: bool) {
        info!(target: LOG_TARGET_APP_LOGIC, "Mining active status changed to: {is_active}");
        self.is_mining_active = is_active;
        self.cleanup_finished_task();

        if let Some(sender) = &self.task_sender {
            if sender
                .send(PoolManagerThreadCommands::UpdateMiningStatus(is_active))
                .is_ok()
            {
                self.emit_cached_or_default_for_active_pool().await;
            } else {
                warn!(
                    target: LOG_TARGET_APP_LOGIC,
                    "Failed to send mining status update to closed task channel"
                );
                self.stop_background_task();
            }
        }
    }

    /// Send a stop command to the background task
    pub fn stop_background_task(&mut self) {
        if let Some(sender) = &self.task_sender
            && let Err(e) = sender.send(PoolManagerThreadCommands::Stop)
        {
            warn!(target: LOG_TARGET_APP_LOGIC, "Failed to send stop command to task: {e}");
        }
        self.task_sender = None;

        if let Some(handle) = self.task_thread.take() {
            handle.abort();
            info!(target: LOG_TARGET_APP_LOGIC, "Stopped periodic pool status update task");
        }
    }

    #[allow(clippy::too_many_lines)]
    pub async fn spawn_periodic_pool_status_update_task(&mut self) {
        self.cleanup_finished_task();
        if self.task_thread.is_some() {
            debug!(target: LOG_TARGET_APP_LOGIC, "Periodic pool status update task is already running");
            self.toggle_mining_active(true).await;
            return;
        }

        info!(target: LOG_TARGET_APP_LOGIC, "Starting periodic pool status update task");

        if let Some(tari_address) = self.cached_mining_address.clone() {
            self.ensure_active_address(&tari_address).await;
            let (task_sender, mut task_receiver) =
                mpsc::unbounded_channel::<PoolManagerThreadCommands>();

            self.task_sender = Some(task_sender);
            self.is_mining_active = true;

            let mut task_state = TaskState::new(
                self.pool_adapter.clone(),
                tari_address,
                self.pool_stats.clone(),
                self.is_mining_active,
                self.pool_stats_event_callback.clone(),
            );

            let mut shutdown_signal = self.task_tracker.get_signal().await;
            let task_tracker = self.task_tracker.get_task_tracker().await;

            self.task_thread = Some(task_tracker.spawn(async move {
                let mut mining_interval = interval(ACTIVE_POLL_INTERVAL);
                mining_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut non_mining_interval = interval(INACTIVE_POLL_INTERVAL);
                non_mining_interval
                    .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut mining_stopped_at: Option<Instant> = None;

                loop {
                    tokio::select! {
                        _ = shutdown_signal.wait() => {
                            info!(target: LOG_TARGET_APP_LOGIC, "Periodic pool status update task received shutdown signal");
                            break;
                        }
                        Some(command) = task_receiver.recv() => {
                            debug!(target: LOG_TARGET_APP_LOGIC, "Task received command: {command:?}");
                            match command {
                                PoolManagerThreadCommands::UpdateMiningAddress(addr) => {
                                    task_state.cached_mining_address = addr;
                                    Self::periodic_update_logic_static(&mut task_state).await;
                                    info!(target: LOG_TARGET_APP_LOGIC, "Task: Updated mining address");
                                }
                                PoolManagerThreadCommands::UpdateMiningStatus(status) => {
                                    info!(target: LOG_TARGET_APP_LOGIC, "Task: Mining status updated to: {status:?}");
                                    task_state.is_mining_active = status;
                                    if status {
                                        mining_stopped_at = None;
                                        task_state.tracking_duration = Duration::ZERO;
                                        mining_interval.reset();
                                    } else if mining_stopped_at.is_none() {
                                        mining_stopped_at = Some(Instant::now());
                                        task_state.tracking_duration = Duration::ZERO;
                                        non_mining_interval.reset();
                                    } else {
                                        // Preserve original stop timestamp while already idle.
                                    }
                                }
                                PoolManagerThreadCommands::UpdatePoolAdapter(adapter) => {
                                    task_state.pool_adapter = adapter.clone();
                                    Self::periodic_update_logic_static(&mut task_state).await;
                                    info!(target: LOG_TARGET_APP_LOGIC, "Task: Updated pool configuration to: {adapter:?}");
                                }
                                PoolManagerThreadCommands::Stop => {
                                    info!(target: LOG_TARGET_APP_LOGIC, "Task: Received stop command");
                                    break;
                                }
                            }
                        }
                        _ = mining_interval.tick() => {
                            if task_state.is_mining_active {
                                task_state.tracking_duration = Duration::ZERO;
                                Self::periodic_update_logic_static(&mut task_state).await;
                            }
                        }
                        _ = non_mining_interval.tick() => {
                            if !task_state.is_mining_active {
                                if let Some(stopped_at) = mining_stopped_at {
                                    task_state.tracking_duration =
                                        Instant::now().saturating_duration_since(stopped_at);
                                    debug!(
                                        target: LOG_TARGET_APP_LOGIC,
                                        "Task: Non-mining interval elapsed: {:?}",
                                        task_state.tracking_duration
                                    );
                                }
                                if task_state.tracking_duration >= INACTIVE_GRACE_PERIOD {
                                    info!(
                                        target: LOG_TARGET_APP_LOGIC,
                                        "Stopping periodic pool status update task - 1 hour grace period expired"
                                    );
                                    break;
                                }
                                Self::periodic_update_logic_static(&mut task_state).await;
                            }
                        }
                    }
                }

                info!(target: LOG_TARGET_APP_LOGIC, "Periodic pool status update task finished");
            }));
        }
    }

    async fn periodic_update_logic_static(task_state: &mut TaskState) {
        let requested_address = task_state.cached_mining_address.clone();
        let pool_status = task_state
            .pool_adapter
            .request_pool_status(requested_address.clone())
            .await;
        match pool_status {
            Ok(status) => {
                if Self::record_pool_status(
                    &task_state.pool_statuses,
                    &task_state.pool_stats_event_callback,
                    task_state.pool_adapter.name(),
                    &requested_address,
                    status.clone(),
                )
                .await
                {
                    info!(target: LOG_TARGET_STATUSES, "Updated pool status: {status:?}");
                }
            }
            Err(e) => {
                warn!(target: LOG_TARGET_STATUSES, "Failed to fetch pool status: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use tari_common::configuration::Network;
    use tari_common_types::tari_address::{TariAddress, TariAddressFeatures};
    use tari_common_types::types::{CompressedPublicKey, PrivateKey};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path, query_param},
    };

    use super::*;
    use crate::mining::pools::adapters::{
        kryptex_pool::KryptexPoolAdapter, lucky_pool::LuckyPoolAdapter,
    };

    fn test_tari_address(seed: u64) -> TariAddress {
        let view_sk = PrivateKey::from(seed);
        let spend_sk = PrivateKey::from(seed.saturating_add(100));
        let view_pk = CompressedPublicKey::from_secret_key(&view_sk);
        let spend_pk = CompressedPublicKey::from_secret_key(&spend_sk);
        TariAddress::new_dual_address(
            view_pk,
            spend_pk,
            Network::Esmeralda,
            TariAddressFeatures::create_one_sided_only(),
            None,
        )
        .expect("valid test TariAddress")
    }

    #[tokio::test]
    async fn switching_mining_address_clears_stale_pool_balances_and_avoids_duplicate_fetches() {
        let server = MockServer::start().await;
        let addr_a = test_tari_address(1);
        let addr_b = test_tari_address(2);

        let pool1_hits_a = Arc::new(AtomicUsize::new(0));
        let pool1_hits_a_clone = pool1_hits_a.clone();
        Mock::given(method("GET"))
            .and(path("/lucky"))
            .and(query_param("address", addr_a.to_base58()))
            .respond_with(move |_req: &wiremock::Request| {
                pool1_hits_a_clone.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_string(
                    r#"{"stats":{"unlocked":5000000,"locked":0,"paid":1000000,"paymentThreshold":2000000,"acceptedShares":12,"rejectedShares":0}}"#,
                )
            })
            .mount(&server)
            .await;

        let pool2_hits_a = Arc::new(AtomicUsize::new(0));
        let pool2_hits_a_clone = pool2_hits_a.clone();
        Mock::given(method("GET"))
            .and(path(format!("/kryptex/{}", addr_a.to_base58())))
            .respond_with(move |_req: &wiremock::Request| {
                pool2_hits_a_clone.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_string(
                    r#"{"total":9.0,"unconfirmed":0.0,"confirmed":9.0,"threshold":20.0,"reached_pct":45.0,"last_active":1700000000}"#,
                )
            })
            .mount(&server)
            .await;

        // Address B fails (e.g. offline/404 on fresh address) so any surviving Address A cache would surface.
        Mock::given(method("GET"))
            .and(path(format!("/kryptex/{}", addr_b.to_base58())))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/lucky"))
            .and(query_param("address", addr_b.to_base58()))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let lucky = PoolApiAdapters::LuckyPool(LuckyPoolAdapter::new(
            "LuckyPoolRANDOMX".to_string(),
            format!("{}/lucky?address=%TARI_ADDRESS%", server.uri()),
        ));
        let kryptex = PoolApiAdapters::Kryptex(KryptexPoolAdapter::new(
            "KryptexPoolRANDOMX".to_string(),
            format!("{}/kryptex/%TARI_ADDRESS%", server.uri()),
        ));

        type RecordedPoolEvent = (HashMap<String, PoolStatus>, PoolStatus);
        let events: Arc<Mutex<Vec<RecordedPoolEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = events.clone();
        let tracker = Arc::new(TaskTrackerUtil::new("test_pool_manager"));

        let mut manager = PoolManager::new(lucky.clone(), tracker, move |map, current| {
            events_sink
                .lock()
                .expect("events mutex")
                .push((map, current));
        });

        // Populate Address A on LuckyPool while task is running, then stop mining and switch to Kryptex.
        manager.handle_new_mining_address(&addr_a).await;
        assert_eq!(pool1_hits_a.load(Ordering::SeqCst), 1);
        manager.spawn_periodic_pool_status_update_task().await;
        manager.toggle_mining_active(false).await;

        // Switching pool while mining is inactive must NOT fire two duplicate HTTP requests.
        manager.handle_pool_change(kryptex).await;
        assert_eq!(
            pool2_hits_a.load(Ordering::SeqCst),
            1,
            "expected exactly 1 HTTP fetch on pool change while inactive"
        );

        events.lock().expect("events mutex").clear();

        // Switch wallet to Address B (whose HTTP fetches 404). Neither Kryptex nor LuckyPool may retain Address A's balances.
        manager.handle_new_mining_address(&addr_b).await;
        manager.handle_pool_change(lucky).await;

        let recorded = events.lock().expect("events mutex").clone();
        assert!(
            !recorded.is_empty(),
            "address switch must emit zeroed pool status to reset UI state"
        );
        for (map, current) in &recorded {
            assert!(
                current.unpaid.abs() < f64::EPSILON && current.accepted_shares == 0,
                "leaked previous wallet current_status after address change: {current:?}"
            );
            for (pool_name, status) in map {
                assert!(
                    status.unpaid.abs() < f64::EPSILON && status.accepted_shares == 0,
                    "leaked previous wallet balance in pool '{pool_name}' after address change: {status:?}"
                );
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn grace_period_resets_across_mining_restart_and_dead_task_channel_recovers() {
        let server = MockServer::start().await;
        let addr = test_tari_address(10);

        Mock::given(method("GET"))
            .and(path("/lucky"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"stats":{"unlocked":1000,"locked":0,"paid":0,"paymentThreshold":2000000,"acceptedShares":1,"rejectedShares":0}}"#,
            ))
            .mount(&server)
            .await;

        let pool2_hits = Arc::new(AtomicUsize::new(0));
        let pool2_hits_clone = pool2_hits.clone();
        Mock::given(method("GET"))
            .and(path(format!("/kryptex/{}", addr.to_base58())))
            .respond_with(move |_req: &wiremock::Request| {
                pool2_hits_clone.fetch_add(1, Ordering::SeqCst);
                ResponseTemplate::new(200).set_body_string(
                    r#"{"total":1.0,"unconfirmed":0.0,"confirmed":1.0,"threshold":20.0,"reached_pct":5.0,"last_active":1700000000}"#,
                )
            })
            .mount(&server)
            .await;

        let lucky = PoolApiAdapters::LuckyPool(LuckyPoolAdapter::new(
            "LuckyPoolRANDOMX".to_string(),
            format!("{}/lucky?address=%TARI_ADDRESS%", server.uri()),
        ));
        let kryptex = PoolApiAdapters::Kryptex(KryptexPoolAdapter::new(
            "KryptexPoolRANDOMX".to_string(),
            format!("{}/kryptex/%TARI_ADDRESS%", server.uri()),
        ));

        let tracker = Arc::new(TaskTrackerUtil::new("test_pool_manager"));
        let mut manager = PoolManager::new(lucky, tracker, |_map, _current| {});

        manager.handle_new_mining_address(&addr).await;
        manager.spawn_periodic_pool_status_update_task().await;
        tokio::task::yield_now().await;

        // First stop: enter idle mode for 10 minutes (2 non-mining 300s ticks).
        manager.toggle_mining_active(false).await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(610)).await;
        tokio::task::yield_now().await;

        // Resume mining for 2 hours (7,200s).
        manager.toggle_mining_active(true).await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(7_200)).await;
        tokio::task::yield_now().await;

        // Stop mining a second time: after 310s (only ~5 minutes idle), the 1-hour grace period MUST still be running!
        manager.toggle_mining_active(false).await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(310)).await;
        tokio::task::yield_now().await;

        assert!(
            manager
                .task_thread
                .as_ref()
                .is_some_and(|handle| !handle.is_finished()),
            "periodic pool task exited prematurely after 5 minutes instead of waiting for fresh 1-hour grace period"
        );

        // Advance past the full 1-hour grace period so the task exits naturally.
        tokio::time::advance(Duration::from_secs(3_600)).await;
        if let Some(handle) = manager.task_thread.take() {
            handle
                .await
                .expect("grace period task should finish cleanly");
        }

        // Switching pools after natural grace-period task exit must clean up the dead channel and fetch immediately.
        tokio::time::resume();
        manager.handle_pool_change(kryptex).await;
        assert_eq!(
            pool2_hits.load(Ordering::SeqCst),
            1,
            "handle_pool_change after grace-period task exit failed to fetch new pool status"
        );
    }

    #[tokio::test]
    async fn in_flight_poll_for_previous_address_cannot_overwrite_switched_address() {
        let server = MockServer::start().await;
        let addr_a = test_tari_address(21);
        let addr_b = test_tari_address(22);

        Mock::given(method("GET"))
            .and(path("/lucky"))
            .and(query_param("address", addr_a.to_base58()))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(std::time::Duration::from_millis(120))
                    .set_body_string(
                        r#"{"stats":{"unlocked":8000000,"locked":0,"paid":0,"paymentThreshold":2000000,"acceptedShares":99,"rejectedShares":0}}"#,
                    ),
            )
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path("/lucky"))
            .and(query_param("address", addr_b.to_base58()))
            .respond_with(ResponseTemplate::new(200).set_body_string("Address not found"))
            .mount(&server)
            .await;

        let lucky = PoolApiAdapters::LuckyPool(LuckyPoolAdapter::new(
            "LuckyPoolRANDOMX".to_string(),
            format!("{}/lucky?address=%TARI_ADDRESS%", server.uri()),
        ));

        let last_unpaid = Arc::new(Mutex::new(0.0_f64));
        let last_unpaid_sink = last_unpaid.clone();
        let tracker = Arc::new(TaskTrackerUtil::new("test_pool_manager"));
        let mut manager = PoolManager::new(lucky, tracker, move |_map, current| {
            *last_unpaid_sink.lock().expect("mutex") = current.unpaid;
        });

        manager.cached_mining_address = Some(addr_a.to_base58());
        manager.spawn_periodic_pool_status_update_task().await;
        // Let the initial 60s interval tick fire an in-flight HTTP request for Address A (delayed 120ms).
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;

        // Switch to Address B while Address A's HTTP poll is still in flight.
        manager.handle_new_mining_address(&addr_b).await;

        // Wait for Address A's delayed HTTP response to return.
        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
        manager.stop_background_task();

        let unpaid = *last_unpaid.lock().expect("mutex");
        assert!(
            unpaid.abs() < f64::EPSILON,
            "stale in-flight poll for Address A overwrote Address B state with unpaid={unpaid}"
        );
    }
}
