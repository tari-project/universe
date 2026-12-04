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

use log::{error, info};
use std::{collections::HashMap, sync::LazyLock};
use tari_shutdown::Shutdown;
use tauri::{AppHandle, Manager};
use tauri_plugin_sentry::sentry;

use tokio::{
    select,
    sync::{
        RwLock,
        watch::{Receiver, Sender},
    },
};

use crate::{
    LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES, UniverseAppState,
    binaries::Binaries,
    configs::{
        config_mining::{ConfigMining, ConfigMiningContent},
        config_pools::ConfigPools,
        pools::{PoolOrigin, gpu_pools::GpuPool},
        trait_config::ConfigImpl,
    },
    events_emitter::EventsEmitter,
    hardware::hardware_status_monitor::HardwareStatusMonitor,
    internal_wallet::InternalWallet,
    mining::{
        GpuConnectionType, MinerControlsState, MiningError,
        gpu::{
            consts::{
                GpuMiner, GpuMinerFeature, GpuMinerStatus, GpuMinerType, MINERS_PRIORITY,
                resolve_selected_miner,
            },
            interface::{GpuMinerInterface, GpuMinerInterfaceTrait},
            miners::{
                GpuCommonInformation, lolminer::LolMinerGpuMiner, tariminer::TariMinerGpuMiner,
            },
        },
        pools::{PoolManagerInterfaceTrait, gpu_pool_manager::GpuPoolManager},
    },
    node::node_adapter::BaseNodeStatus,
    process_adapter::ProcessAdapter,
    process_watcher::{ProcessWatcher, ProcessWatcherStats},
    systemtray_manager::{SystemTrayEvents, SystemTrayManager},
    tasks_tracker::TasksTrackers,
};

static INSTANCE: LazyLock<RwLock<GpuManager>> = LazyLock::new(|| RwLock::new(GpuManager::new()));

pub struct GpuManager {
    app_handle: Option<AppHandle>,
    // ======= Miner config =======
    selected_miner: GpuMinerType,
    available_miners: HashMap<GpuMinerType, GpuMiner>,
    // ======= Process watcher =======
    process_watcher: ProcessWatcher<GpuMinerInterface>,
    // ======= Parameters tracking =======
    status_thread_shutdown: Shutdown,
    process_stats_collector: Sender<ProcessWatcherStats>,
    gpu_internal_status_channel: Sender<GpuMinerStatus>,
    gpu_external_status_channel: Sender<GpuMinerStatus>,
    node_status_channel: Option<Receiver<BaseNodeStatus>>, // Optional, only if connected to a node
    detected_devices: Vec<GpuCommonInformation>,
    // ======= Cached config =======
    connection_type: GpuConnectionType,
    /// The mode the running process was started with. It differs from the
    /// config's `selected_mining_mode` while a new mode is being applied, and
    /// is what the scheduler uses to decide whether a restart is actually
    /// needed: the config only claims a mode, this records what the process
    /// really runs. `None` while no process is tracked.
    applied_mining_mode: Option<String>,
    #[allow(dead_code)]
    tari_address: Option<String>,
    #[allow(dead_code)]
    pool: Option<GpuPool>,
    #[allow(dead_code)]
    intensity_percentage: Option<u32>,
    #[allow(dead_code)]
    worker_name: Option<String>,
}

impl GpuManager {
    pub fn new() -> Self {
        Self {
            app_handle: None,
            // ======= Miner config =======
            selected_miner: GpuMinerType::LolMiner,
            available_miners: HashMap::new(),
            detected_devices: Vec::new(),
            // ======= Process watcher =======
            process_watcher: ProcessWatcher::new(
                GpuMinerInterface::LolMiner(LolMinerGpuMiner::default()),
                Sender::new(ProcessWatcherStats::default()),
            ),
            // ======= Parameters tracking =======
            status_thread_shutdown: Shutdown::new(),
            process_stats_collector: Sender::new(ProcessWatcherStats::default()),
            gpu_external_status_channel: Sender::new(GpuMinerStatus::default_with_algorithm(
                GpuMinerType::LolMiner.main_algorithm(),
            )),
            gpu_internal_status_channel: Sender::new(GpuMinerStatus::default_with_algorithm(
                GpuMinerType::LolMiner.main_algorithm(),
            )),
            node_status_channel: None,
            // ======= Cached config =======
            connection_type: GpuConnectionType::default(),
            applied_mining_mode: None,
            tari_address: None,
            pool: None,
            intensity_percentage: None,
            worker_name: None,
        }
    }

    pub async fn read() -> tokio::sync::RwLockReadGuard<'static, GpuManager> {
        INSTANCE.read().await
    }

    pub async fn write() -> tokio::sync::RwLockWriteGuard<'static, GpuManager> {
        INSTANCE.write().await
    }

    /// The miner that is currently loaded into the process watcher.
    /// This is not always the miner saved in the config: an automatic fallback changes this one and
    /// deliberately leaves the saved choice alone.
    pub fn selected_miner(&self) -> &GpuMinerType {
        &self.selected_miner
    }

    pub async fn load_app_handle(&mut self, app_handle: AppHandle) {
        self.app_handle = Some(app_handle);
    }

    pub async fn initialize(
        process_stats_collector: Sender<ProcessWatcherStats>,
        status_channel: Sender<GpuMinerStatus>,
        node_status_channel: Option<Receiver<BaseNodeStatus>>,
    ) {
        let mut instance = INSTANCE.write().await;

        instance.process_stats_collector = process_stats_collector;
        instance.gpu_external_status_channel = status_channel;
        instance.node_status_channel = node_status_channel;
    }

    // Loads the miner the user picked, or the highest priority healthy one when that miner cannot
    // be used on this machine
    pub async fn load_saved_miner(&mut self) -> Result<(), anyhow::Error> {
        let saved_gpu_miner_type = ConfigMining::content().await.gpu_miner_type().clone();
        let Some(selected_gpu_miner_type) =
            resolve_selected_miner(&saved_gpu_miner_type, &self.available_miners)
        else {
            return Err(anyhow::anyhow!("No available gpu miners to load"));
        };

        if selected_gpu_miner_type == saved_gpu_miner_type {
            info!(target: LOG_TARGET_APP_LOGIC, "Loaded saved gpu miner: {selected_gpu_miner_type}");
        } else {
            info!(target: LOG_TARGET_APP_LOGIC, "Saved gpu miner {saved_gpu_miner_type} is not usable, falling back to: {selected_gpu_miner_type}");
        }

        self.switch_miner(selected_gpu_miner_type).await?;

        Ok(())
    }

    pub async fn load_miner(
        &mut self,
        miner: GpuMinerType,
        is_healthy: bool,
        last_error: Option<String>,
    ) {
        let miner = GpuMiner::new(miner, is_healthy, last_error);
        self.available_miners
            .insert(miner.miner_type.clone(), miner);
    }

    fn set_miner_health(
        &mut self,
        miner_type: &GpuMinerType,
        is_healthy: bool,
        last_error: Option<String>,
    ) {
        if let Some(miner) = self.available_miners.get_mut(miner_type) {
            miner.is_healthy = is_healthy;
            miner.last_error = last_error;
        }
    }

    /// Whether any loaded miner is in a state we could mine with.
    ///
    /// A miner whose binary failed to initialize, or that found no device it can mine on, is
    /// loaded but unhealthy. On a machine without a usable GPU every miner ends up that way.
    pub fn has_healthy_miner(&self) -> bool {
        self.available_miners.values().any(|miner| miner.is_healthy)
    }

    /// Handles loading the pool connection for the selected miner.
    /// If the selected miner does not support pool mining, it attempts to switch to a fallback miner that does.
    /// If no suitable miner is found, an error is returned.
    async fn handle_pool_connection_load(&mut self) -> Result<(), anyhow::Error> {
        let current_pool_data = ConfigPools::content().await.current_gpu_pool().clone();
        if self.selected_miner.is_pool_mining_supported()
            && self
                .selected_miner
                .is_pool_supported(&current_pool_data.pool_type)
        {
            self.process_watcher
                .adapter
                .load_connection_type(GpuConnectionType::Pool {
                    pool_url: current_pool_data.pool_url,
                })
                .await?;
        } else {
            // check if there is other minre that supports pool mining and switch to it if yes and then load pool connection to adapter
            let fallback_miner = MINERS_PRIORITY
                .iter()
                .find(|miner_type| {
                    let is_healthy = self
                        .available_miners
                        .get(miner_type)
                        .map(|m| m.is_healthy)
                        .unwrap_or(false);

                    is_healthy
                        && *miner_type != &self.selected_miner
                        && miner_type.is_pool_mining_supported()
                        && miner_type.is_pool_supported(&current_pool_data.pool_type)
                })
                .cloned();

            if let Some(fallback_miner) = fallback_miner {
                info!(target: LOG_TARGET_APP_LOGIC, "Selected gpu miner does not support pool mining, switching to fallback miner: {fallback_miner}");
                self.switch_miner(fallback_miner).await?;
                let current_pool_data = ConfigPools::content().await.current_gpu_pool().clone();

                self.process_watcher
                    .adapter
                    .load_connection_type(GpuConnectionType::Pool {
                        pool_url: current_pool_data.pool_url,
                    })
                    .await?;
            } else {
                return Err(anyhow::anyhow!(
                    "Selected gpu miner does not support pool mining and no other miners are available"
                ));
            }
        }
        Ok(())
    }

    /// Handles loading the node connection for the selected miner.
    /// If the selected miner does not support solo mining, it attempts to switch to a fallback miner that does.
    /// If no suitable miner is found, an error is returned.
    async fn handle_node_connection_load(
        &mut self,
        grpc_node_address: String,
    ) -> Result<(), anyhow::Error> {
        if self.selected_miner.is_solo_mining_supported() {
            self.process_watcher
                .adapter
                .load_connection_type(GpuConnectionType::Node {
                    node_grpc_address: grpc_node_address,
                })
                .await?;
        } else {
            // check if there is other minre that supports solo mining and switch to it if yes and then load node connection to adapter
            let fallback_miner = MINERS_PRIORITY
                .iter()
                .find(|miner_type| {
                    let is_healthy = self
                        .available_miners
                        .get(miner_type)
                        .map(|m| m.is_healthy)
                        .unwrap_or(false);

                    is_healthy
                        && *miner_type != &self.selected_miner
                        && miner_type.is_solo_mining_supported()
                })
                .cloned();

            if let Some(fallback_miner) = fallback_miner {
                info!(target: LOG_TARGET_APP_LOGIC, "Selected gpu miner does not support solo mining, switching to fallback miner: {fallback_miner}");
                self.switch_miner(fallback_miner).await?;
                self.process_watcher
                    .adapter
                    .load_connection_type(GpuConnectionType::Node {
                        node_grpc_address: grpc_node_address,
                    })
                    .await?;
            } else {
                return Err(anyhow::anyhow!(
                    "Selected gpu miner does not support solo mining and no other miners are available"
                ));
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_mining(&mut self) -> Result<(), anyhow::Error> {
        info!(target: LOG_TARGET_APP_LOGIC, "Starting gpu miner: {}", self.selected_miner);
        info!(target: LOG_TARGET_APP_LOGIC, "Adapter miner type: {}", self.process_watcher.adapter.name());

        match self.start_mining_inner().await {
            Ok(started_mode) => {
                if let Some(mode) = started_mode {
                    // Record what this process actually runs with: the mode
                    // read together with the usage percentage at spawn time.
                    // The scheduler compares against this, not the config, so
                    // a restart that failed halfway cannot leave the miner
                    // stuck on an old mode the config already claims is gone.
                    self.applied_mining_mode = Some(mode);
                }
                info!(target: LOG_TARGET_APP_LOGIC, "Started gpu miner: {}", self.selected_miner);
                EventsEmitter::emit_update_gpu_miner_state(MinerControlsState::Started).await;
                SystemTrayManager::send_event(SystemTrayEvents::GpuMiningActivity(true)).await;
                Ok(())
            }
            Err(e) => {
                let err_msg = format!("Could not start GPU mining: {e}");

                // Only report genuine operational failures to Sentry, not user-environment issues
                if MiningError::is_user_environment_error(&e) {
                    info!(target: LOG_TARGET_APP_LOGIC, "{err_msg}");
                } else {
                    error!(target: LOG_TARGET_APP_LOGIC, "{err_msg}");
                    sentry::capture_message(&err_msg, sentry::Level::Error);
                }

                EventsEmitter::emit_update_gpu_miner_state(MinerControlsState::Stopped).await;
                SystemTrayManager::send_event(SystemTrayEvents::GpuMiningActivity(false)).await;
                Err(anyhow::anyhow!("{err_msg}"))
            }
        }
    }

    /// Restarts the miner so it picks up the currently configured mining mode.
    ///
    /// The miner reads its mode settings (intensity) only in
    /// `start_mining_inner`, and `start_mining` returns early when the miner
    /// is already running, so a mode change has no effect on a running miner
    /// until it is stopped and started again. A stopped miner is simply
    /// started, which already uses the configured mode.
    pub async fn restart_mining(&mut self) -> Result<(), anyhow::Error> {
        if self.is_running() {
            self.stop_mining().await?;
        }
        self.start_mining().await
    }

    /// Returns the mining mode a new process was started with. `None` means
    /// the miner was already running (and therefore still uses its previous
    /// mode).
    async fn start_mining_inner(&mut self) -> Result<Option<String>, anyhow::Error> {
        let gpu_mining_enabled = *ConfigMining::content().await.gpu_mining_enabled();

        if !gpu_mining_enabled {
            return Err(MiningError::GpuMiningDisabled.into());
        }

        if self.process_watcher.is_running() {
            info!(target: LOG_TARGET_APP_LOGIC, "GPU miner is already running");
            return Ok(None);
        }

        EventsEmitter::emit_update_gpu_miner_state(MinerControlsState::Initiated).await;

        match self.app_handle.clone() {
            Some(app_handle) => {
                let base_path = app_handle
                    .path()
                    .app_local_data_dir()
                    .expect("Could not get data dir");
                let config_path = app_handle
                    .path()
                    .app_config_dir()
                    .expect("Could not get config dir");
                let log_path = app_handle
                    .path()
                    .app_log_dir()
                    .expect("Could not get log dir");

                let global_shutdown_signal =
                    TasksTrackers::current().gpu_mining_phase.get_signal().await;

                let task_tracker = TasksTrackers::current()
                    .gpu_mining_phase
                    .get_task_tracker()
                    .await;

                let tari_address = InternalWallet::tari_address().await?;
                let mining_config = ConfigMining::content().await;
                let gpu_usage_percentage = mining_config.get_selected_gpu_usage_percentage();
                let started_mode = mining_config.selected_mining_mode().clone();

                if *ConfigPools::content().await.gpu_pool_enabled() {
                    self.handle_pool_connection_load().await?;
                } else {
                    let app_state = app_handle.state::<UniverseAppState>();
                    let grpc_node_address = app_state.node_manager.get_grpc_address().await?;
                    self.handle_node_connection_load(grpc_node_address).await?;
                }

                let binary = match self.selected_miner {
                    GpuMinerType::LolMiner => Binaries::LolMiner,
                    GpuMinerType::TariMiner => Binaries::TariMiner,
                };

                // Worker name format depends on the pool
                // LuckyPool: .Tari-Universe
                // Kryptex: /Tari-Universe
                // SupportXTM: Not specified so we use None
                let worker_name = match ConfigPools::content().await.current_gpu_pool().pool_origin
                {
                    PoolOrigin::LuckyPool => Some(".Tari-universe"),
                    PoolOrigin::SupportXTM => None,
                    PoolOrigin::Kryptex => Some("/Tari-universe"),
                };

                let excluded_devices = ConfigMining::content()
                    .await
                    .get_excluded_devices(&self.selected_miner);

                self.process_watcher
                    .adapter
                    .load_tari_address(&tari_address.to_base58())
                    .await?;
                self.process_watcher
                    .adapter
                    .load_worker_name(worker_name)
                    .await?;
                self.process_watcher
                    .adapter
                    .load_intensity_percentage(gpu_usage_percentage)
                    .await?;
                self.process_watcher
                    .adapter
                    .load_excluded_devices(excluded_devices)
                    .await?;

                info!(target: LOG_TARGET_APP_LOGIC, "Starting gpu miner process watcher with binary: {:?}", binary);

                self.process_watcher
                    .start(
                        base_path,
                        config_path,
                        log_path,
                        binary,
                        global_shutdown_signal,
                        task_tracker,
                    )
                    .await?;

                info!(target: LOG_TARGET_APP_LOGIC, "Started gpu miner process watcher");

                if *ConfigPools::content().await.gpu_pool_enabled() {
                    GpuPoolManager::start_stats_watcher().await;
                    info!(target: LOG_TARGET_APP_LOGIC, "Started gpu miner pool watcher");
                }
                self.status_thread_shutdown = Shutdown::new();
                self.initialize_status_updates().await;
                info!(target: LOG_TARGET_APP_LOGIC, "Initialized gpu miner status updates");

                Ok(Some(started_mode))
            }
            _ => Err(anyhow::anyhow!("App handle is not set")),
        }
    }

    pub fn is_running(&self) -> bool {
        self.process_watcher.is_running()
    }

    /// The mining mode the running process was started with, if the process
    /// is tracked by this manager.
    pub fn applied_mining_mode(&self) -> Option<&str> {
        self.applied_mining_mode.as_deref()
    }

    pub async fn stop_mining(&mut self) -> Result<(), anyhow::Error> {
        info!(target: LOG_TARGET_APP_LOGIC, "Stopping gpu miner");
        {
            let _res =
                self.gpu_external_status_channel
                    .send(GpuMinerStatus::default_with_algorithm(
                        self.selected_miner.main_algorithm(),
                    ));
            self.process_watcher.status_monitor = None;
            self.process_watcher.stop().await?;
            self.applied_mining_mode = None;
            self.status_thread_shutdown.trigger();
        }

        info!(target: LOG_TARGET_APP_LOGIC, "Stopped gpu miner process");
        // Mark mining as stopped in pool manager
        // It will handle stopping the stats watcher after 1 hour of grace period
        GpuPoolManager::handle_mining_status_change(false).await;
        info!(target: LOG_TARGET_APP_LOGIC, "Marked mining as stopped in pool manager");
        EventsEmitter::emit_update_gpu_miner_state(MinerControlsState::Stopped).await;
        SystemTrayManager::send_event(SystemTrayEvents::GpuMiningActivity(false)).await;
        info!(target: LOG_TARGET_APP_LOGIC, "Stopped gpu miner");
        Ok(())
    }

    pub async fn switch_miner(&mut self, new_miner: GpuMinerType) -> Result<(), anyhow::Error> {
        info!(target: LOG_TARGET_APP_LOGIC, "Switching gpu miner to: {new_miner}");
        if let Some(miner) = self.available_miners.get(&new_miner) {
            info!(target: LOG_TARGET_APP_LOGIC, "Found selected gpu miner in available miners");
            let miner_type = miner.miner_type.clone();
            let mut adapter = self.resolve_miner_interface(&miner_type);
            adapter.detect_devices().await?;
            let miner_cloned = miner.clone();
            info!(target: LOG_TARGET_APP_LOGIC, "Resolved selected gpu miner interface");

            self.stop_mining().await.ok();

            let detected_devices = adapter.get_gpu_devices().to_vec();
            let marked_unhealthy =
                self.apply_switched_miner_devices(miner_type.clone(), detected_devices);
            self.process_watcher.adapter = adapter;
            info!(target: LOG_TARGET_APP_LOGIC, "Set selected gpu miner interface in process watcher");
            EventsEmitter::emit_update_selected_gpu_miner(miner_cloned.miner_type).await;
            if marked_unhealthy {
                EventsEmitter::emit_available_gpu_miners(self.available_miners.clone()).await;
            }
            GpuPoolManager::handle_miner_switch(new_miner.clone()).await;
        } else {
            return Err(anyhow::anyhow!("Selected gpu miner is not available"));
        }
        info!(target: LOG_TARGET_APP_LOGIC, "Switched gpu miner to: {new_miner}");
        Ok(())
    }

    /// Switches to the miner the user picked and remembers it as their choice.
    ///
    /// Only this path writes the config. Every automatic switch (start-up resolution, pool and node
    /// capability fallbacks, health fallbacks) goes through `switch_miner`, so a fallback never
    /// silently rewrites what the user asked for and the saved choice is honoured again as soon as
    /// the miner works.
    pub async fn select_miner_by_user(
        &mut self,
        new_miner: GpuMinerType,
    ) -> Result<(), anyhow::Error> {
        self.switch_miner(new_miner.clone()).await?;
        ConfigMining::update_field(ConfigMiningContent::set_gpu_miner_type, new_miner).await?;
        HardwareStatusMonitor::current()
            .decide_if_gpu_mining_is_recommended(&self.detected_devices)
            .await?;
        Ok(())
    }

    /// Will need to mark current seleceted miner as unhealthy and switch to another one based on priority
    /// If no other miners are available, we will just mark the current one as unhealthy and emit the status
    pub async fn handle_unhealthy_miner(&mut self) -> Result<(), anyhow::Error> {
        info!(target: LOG_TARGET_APP_LOGIC, "Handling unhealthy gpu miner");

        // mark current miner as unhealthy
        if let Some(current_miner) = self.available_miners.get_mut(&self.selected_miner) {
            current_miner.is_healthy = false;
            current_miner.last_error =
                Some("Miner process crashed or became unresponsive".to_string());
        }
        // Publish it straight away. This call can be cancelled (the watcher races it against
        // shutdown), and leaving the frontend showing a miner as healthy after we stopped treating
        // it as such is worse than emitting the same state twice.
        EventsEmitter::emit_available_gpu_miners(self.available_miners.clone()).await;

        let fallback_miner = MINERS_PRIORITY
            .iter()
            .find(|miner_type| {
                let is_healthy = self
                    .available_miners
                    .get(miner_type)
                    .map(|m| m.is_healthy)
                    .unwrap_or(false);

                is_healthy && *miner_type != &self.selected_miner
            })
            .cloned();

        if let Some(fallback_miner) = fallback_miner {
            info!(target: LOG_TARGET_APP_LOGIC, "Switching to fallback gpu miner: {fallback_miner}");
            TasksTrackers::current()
                .gpu_mining_phase
                .get_task_tracker()
                .await
                .spawn(async move {
                    // One critical section for both halves: taking the lock twice lets a queued
                    // stop_gpu_mining land in between, so the user's stop would be undone by the
                    // start below.
                    let mut manager = GpuManager::write().await;

                    // The switch fails when the fallback cannot be used either, and the adapter is
                    // then still the miner we just marked unhealthy. Starting anyway would restart
                    // exactly that miner, and the fallback latch is already set, so nothing would
                    // ever get it out of that loop.
                    if let Err(e) = manager.switch_miner(fallback_miner).await {
                        error!(target: LOG_TARGET_APP_LOGIC, "Failed to switch to fallback gpu miner, leaving mining stopped: {e}");
                        return;
                    }

                    if let Err(e) = manager.start_mining().await {
                        error!(target: LOG_TARGET_APP_LOGIC, "Failed to start mining with fallback gpu miner: {e}");
                    }
                });
        } else {
            error!(target: LOG_TARGET_APP_LOGIC, "No healthy gpu miners left to switch to");
            //TODO Probably we will need to handle it better in the future, app modules maybe need to know that no miners are healthy ?
        }

        EventsEmitter::emit_available_gpu_miners(self.available_miners.clone()).await;

        Ok(())
    }

    pub async fn is_current_miner_healthy(&self) -> bool {
        self.available_miners
            .get(&self.selected_miner)
            .map(|m| m.is_healthy)
            .unwrap_or(false)
    }

    /// Whether any available GPU miner advertises solo (node) mining.
    ///
    /// Disabling the GPU pool switches mining to a direct node connection, which
    /// [`Self::handle_node_connection_load`] can only satisfy when some miner supports
    /// it. When nothing does, that path always fails, so callers should refuse to enter
    /// it rather than leave GPU mining unable to start.
    ///
    /// Reads each miner's advertised `features` rather than re-deriving them from its
    /// type, so this matches exactly what was registered and emitted to the frontend.
    pub fn is_solo_mining_supported(&self) -> bool {
        self.available_miners
            .values()
            .any(|miner| miner.features.contains(&GpuMinerFeature::SoloMining))
    }

    /// Will need to mark current seleceted miner as healthy if it was unhealthy before
    /// If the miner was healthy before, we do nothing
    /// Mainly for cases when the miner was unhealthy and user want to try again and this time it works
    pub async fn handle_healthy_miner(&mut self) -> Result<(), anyhow::Error> {
        // mark current miner as healthy
        if let Some(current_miner) = self.available_miners.get_mut(&self.selected_miner) {
            if !current_miner.is_healthy {
                current_miner.is_healthy = true;
                current_miner.last_error = None;
            }
            EventsEmitter::emit_update_selected_gpu_miner(current_miner.miner_type.clone()).await;
        }

        EventsEmitter::emit_available_gpu_miners(self.available_miners.clone()).await;

        Ok(())
    }

    fn apply_switched_miner_devices(
        &mut self,
        miner_type: GpuMinerType,
        detected_devices: Vec<GpuCommonInformation>,
    ) -> bool {
        let all_refused = !detected_devices.iter().any(GpuCommonInformation::can_mine);
        if all_refused {
            let reason = refusal_reason(&detected_devices);
            self.set_miner_health(&miner_type, false, Some(reason));
        }
        self.selected_miner = miner_type;
        self.detected_devices = detected_devices;
        all_refused
    }

    fn apply_detection_results(
        &mut self,
        saved_miner: &GpuMinerType,
        results: Vec<(
            GpuMinerType,
            Result<Vec<GpuCommonInformation>, anyhow::Error>,
        )>,
    ) -> Result<(), anyhow::Error> {
        let mut successful_detection = false;
        let mut healthy_miners = Vec::new();
        let mut unhealthy_miners = Vec::new();
        let mut devices_by_miner = HashMap::new();

        for (miner_type, detection_result) in results {
            match detection_result {
                Ok(devices) => {
                    successful_detection = true;
                    if devices.iter().any(GpuCommonInformation::can_mine) {
                        healthy_miners.push(miner_type.clone());
                        info!(target: LOG_TARGET_APP_LOGIC, "Devices detected with miner: {miner_type}");
                    } else {
                        let reason = refusal_reason(&devices);
                        info!(
                            target: LOG_TARGET_APP_LOGIC,
                            "Miner {miner_type} refused every detected GPU: {reason}"
                        );
                        unhealthy_miners.push((miner_type.clone(), reason));
                    }
                    devices_by_miner.insert(miner_type, devices);
                }
                Err(e) => {
                    error!(target: LOG_TARGET_APP_LOGIC, "Device detection failed for miner {miner_type}: {e}");
                    unhealthy_miners.push((miner_type, "Device detection failed".to_string()));
                }
            }
        }

        // Detection can be retried, on Windows after installing GPU drivers, so a success has to
        // clear the failure an earlier attempt recorded or the miner stays unusable for good.
        for miner_type in healthy_miners {
            self.set_miner_health(&miner_type, true, None);
        }

        for (miner_type, reason) in unhealthy_miners {
            self.set_miner_health(&miner_type, false, Some(reason));
            info!(target: LOG_TARGET_APP_LOGIC, "Marked miner {miner_type} as unhealthy due to detection failure");
        }

        if !successful_detection {
            self.detected_devices.clear();
            return Err(anyhow::anyhow!("No miners detected any devices"));
        }

        let resolved_miner = resolve_selected_miner(saved_miner, &self.available_miners);
        self.detected_devices = resolved_miner
            .as_ref()
            .and_then(|miner_type| devices_by_miner.remove(miner_type))
            .or_else(|| {
                std::iter::once(saved_miner)
                    .chain(MINERS_PRIORITY)
                    .find_map(|miner_type| devices_by_miner.remove(miner_type))
            })
            .unwrap_or_default();

        Ok(())
    }

    /// Should iterate over available miners and detect devices for each of them
    /// If at least one miner detects devices, we consider the detection successful
    ///  If detection fails for some of the miners we need to remove them from available miners
    /// If no miners are left, we return an error
    pub async fn detect_devices(&mut self) -> Result<(), anyhow::Error> {
        let saved_miner = ConfigMining::content().await.gpu_miner_type().clone();
        let mut results = Vec::new();

        // Iterate in priority order so the devices the highest priority miner sees are the ones
        // that end up published last, instead of depending on the hash map iteration order
        for miner_type in MINERS_PRIORITY.iter().rev() {
            if !self.available_miners.contains_key(miner_type) {
                continue;
            }
            let mut adapter = self.resolve_miner_interface(miner_type);
            let detection_result = adapter
                .detect_devices()
                .await
                .map(|()| adapter.get_gpu_devices().to_vec());
            results.push((miner_type.clone(), detection_result));
        }

        self.apply_detection_results(&saved_miner, results)?;
        EventsEmitter::emit_detected_devices(self.detected_devices.clone()).await;
        EventsEmitter::emit_available_gpu_miners(self.available_miners.clone()).await;

        Ok(())
    }

    /// The devices the resolved or selected miner found, as of the last detection or miner switch.
    pub fn detected_devices(&self) -> &[GpuCommonInformation] {
        &self.detected_devices
    }

    fn resolve_miner_interface(&self, miner_type: &GpuMinerType) -> GpuMinerInterface {
        match miner_type {
            GpuMinerType::LolMiner => GpuMinerInterface::LolMiner(LolMinerGpuMiner::new(
                self.gpu_internal_status_channel.clone(),
            )),
            GpuMinerType::TariMiner => GpuMinerInterface::TariMiner(TariMinerGpuMiner::new(
                self.gpu_internal_status_channel.clone(),
            )),
        }
    }

    pub async fn initialize_status_updates(&mut self) {
        let mut gpu_internal_status_reciever = self.gpu_internal_status_channel.subscribe();
        let gpu_external_status_channel = self.gpu_external_status_channel.clone();
        let connection_type = self.connection_type.clone();
        let mut last_known_status = self.gpu_internal_status_channel.borrow().clone();

        let mut internal_shutdown_signal = self.status_thread_shutdown.to_signal();
        let mut global_shutdown_signal =
            TasksTrackers::current().gpu_mining_phase.get_signal().await;
        let task_tracker = TasksTrackers::current()
            .gpu_mining_phase
            .get_task_tracker()
            .await;

        task_tracker.spawn(async move {
            loop {
                select! {
                    _ = internal_shutdown_signal.wait() => {
                        info!(target: LOG_TARGET_STATUSES, "Shutting down gpu miner status updates");
                        EventsEmitter::emit_gpu_mining_update(GpuMinerStatus::default_with_algorithm(
                            last_known_status.algorithm.clone(),
                        )).await;
                        SystemTrayManager::send_event(SystemTrayEvents::GpuHashrate(0.0)).await;
                        break;
                    },
                    _ = global_shutdown_signal.wait() => {
                        info!(target: LOG_TARGET_STATUSES, "Shutting down gpu miner status updates");
                        // Emit a final stopped status; otherwise frontends keep
                        // the last is_mining=true forever when a phase restart
                        // (e.g. exchange-miner switch) kills this loop.
                        EventsEmitter::emit_gpu_mining_update(GpuMinerStatus::default_with_algorithm(
                            last_known_status.algorithm.clone(),
                        )).await;
                        SystemTrayManager::send_event(SystemTrayEvents::GpuHashrate(0.0)).await;
                        break;
                    },
                    updated_status = gpu_internal_status_reciever.changed() => {
                        if updated_status.is_ok() {
                            let status = gpu_internal_status_reciever.borrow().clone();
                            let paresd_status = match connection_type {
                                GpuConnectionType::Node { .. } => status.clone(),
                                GpuConnectionType::Pool { .. } => Self::handle_pool_connection_type_status_change(status.clone()).await,
                            };
                            let _res = gpu_external_status_channel.send(paresd_status.clone());
                            last_known_status = paresd_status.clone();
                            EventsEmitter::emit_gpu_mining_update(paresd_status.clone()).await;

                            info!(target: LOG_TARGET_STATUSES, "Gpu hashrate: {}", paresd_status.hash_rate);
                            SystemTrayManager::send_event(SystemTrayEvents::GpuHashrate(paresd_status.hash_rate)).await;
                        } else {
                            break;
                        }
                    }
                }
            }
        });
    }

    async fn handle_pool_connection_type_status_change(
        gpu_status: GpuMinerStatus,
    ) -> GpuMinerStatus {
        gpu_status
    }

    pub async fn on_app_exit(&self) {
        match self
            .process_watcher
            .adapter
            .ensure_no_hanging_processes_are_running()
            .await
        {
            Ok(_) => {
                info!(target: LOG_TARGET_APP_LOGIC, "GpuManager::on_app_exit completed successfully");
            }
            Err(e) => {
                error!(target: LOG_TARGET_APP_LOGIC, "GpuManager::on_app_exit failed: {}", e);
            }
        }
    }

    #[allow(dead_code)]
    pub async fn handle_selected_miner_not_available() {
        todo!()
    }
    #[allow(dead_code)]
    pub fn handle_mining_address_change(_new_address: &str) {
        todo!()
    }
    #[allow(dead_code)]
    pub fn handle_mining_pool_change(_enabled: bool) {
        todo!()
    }
}

fn refusal_reason(devices: &[GpuCommonInformation]) -> String {
    devices
        .iter()
        .find(|device| device.is_known_unmineable())
        .and_then(|device| device.unsupported_reason.clone())
        .unwrap_or_else(|| "No detected GPU can mine C29".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_manager_with_no_miners_has_nothing_healthy() {
        let manager = GpuManager::new();
        assert!(!manager.has_healthy_miner());
    }

    #[tokio::test]
    async fn a_miner_that_failed_detection_does_not_count_as_healthy() {
        let mut manager = GpuManager::new();
        manager
            .load_miner(
                GpuMinerType::LolMiner,
                false,
                Some("Device detection failed".to_string()),
            )
            .await;
        assert!(!manager.has_healthy_miner());
    }

    #[tokio::test]
    async fn a_successful_retry_restores_a_miner_that_failed_detection_before() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;

        manager.set_miner_health(
            &GpuMinerType::LolMiner,
            false,
            Some("Device detection failed".to_string()),
        );
        assert!(!manager.has_healthy_miner());

        manager.set_miner_health(&GpuMinerType::LolMiner, true, None);
        assert!(manager.has_healthy_miner());
        let miner = &manager.available_miners[&GpuMinerType::LolMiner];
        assert_eq!(miner.last_error, None);
    }

    #[tokio::test]
    async fn one_healthy_miner_is_enough() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        assert!(manager.has_healthy_miner());
    }

    use crate::mining::gpu::consts::GpuMiningAlgorithm;

    fn miner_advertising(features: Vec<GpuMinerFeature>) -> GpuMiner {
        GpuMiner {
            miner_type: GpuMinerType::LolMiner,
            is_healthy: true,
            last_error: None,
            features,
            supported_algorithms: vec![GpuMiningAlgorithm::C29],
        }
    }

    #[test]
    fn solo_mining_unsupported_when_no_miners_are_available() {
        let manager = GpuManager::new();

        assert!(!manager.is_solo_mining_supported());
    }

    #[test]
    fn solo_mining_unsupported_when_no_miner_advertises_it() {
        let mut manager = GpuManager::new();
        manager.available_miners.insert(
            GpuMinerType::LolMiner,
            miner_advertising(vec![
                GpuMinerFeature::PoolMining,
                GpuMinerFeature::DeviceExclusion,
            ]),
        );

        assert!(!manager.is_solo_mining_supported());
    }

    #[test]
    fn solo_mining_supported_when_a_miner_advertises_it() {
        let mut manager = GpuManager::new();
        manager.available_miners.insert(
            GpuMinerType::LolMiner,
            miner_advertising(vec![
                GpuMinerFeature::SoloMining,
                GpuMinerFeature::PoolMining,
            ]),
        );

        assert!(manager.is_solo_mining_supported());
    }

    /// An unhealthy miner still advertises its capabilities, so the gate stays open on
    /// capability alone - health is a transient runtime concern handled separately by
    /// the fallback search in `handle_node_connection_load`.
    #[test]
    fn solo_mining_support_ignores_miner_health() {
        let mut manager = GpuManager::new();
        let mut miner = miner_advertising(vec![GpuMinerFeature::SoloMining]);
        miner.is_healthy = false;
        manager
            .available_miners
            .insert(GpuMinerType::LolMiner, miner);

        assert!(manager.is_solo_mining_supported());
    }

    fn test_device(
        name: &str,
        is_mineable: Option<bool>,
        unsupported_reason: Option<&str>,
    ) -> GpuCommonInformation {
        GpuCommonInformation {
            name: name.to_string(),
            device_id: 0,
            vendor: "NVIDIA".to_string(),
            memory_mb: Some(16384),
            is_mineable,
            unsupported_reason: unsupported_reason.map(str::to_string),
        }
    }

    #[tokio::test]
    async fn fallback_miner_devices_are_kept_when_lolminer_fails_detection() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        manager
            .load_miner(GpuMinerType::TariMiner, true, None)
            .await;

        let tariminer_gpu = test_device("NVIDIA GeForce RTX 5090", None, None);
        manager
            .apply_detection_results(
                &GpuMinerType::LolMiner,
                vec![
                    (GpuMinerType::TariMiner, Ok(vec![tariminer_gpu.clone()])),
                    (
                        GpuMinerType::LolMiner,
                        Err(anyhow::anyhow!("AV quarantined lolMiner")),
                    ),
                ],
            )
            .expect("TariMiner detected a usable GPU");

        assert!(!manager.available_miners[&GpuMinerType::LolMiner].is_healthy);
        assert!(manager.available_miners[&GpuMinerType::TariMiner].is_healthy);
        assert_eq!(manager.detected_devices(), &[tariminer_gpu]);
    }

    #[tokio::test]
    async fn saved_miner_devices_win_when_multiple_miners_pass_detection() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        manager
            .load_miner(GpuMinerType::TariMiner, true, None)
            .await;

        let lolminer_gpu = test_device("Radeon RX 7900 XTX (lolMiner)", Some(true), None);
        let tariminer_gpu = test_device("Radeon RX 7900 XTX (TARI.Miner)", None, None);
        manager
            .apply_detection_results(
                &GpuMinerType::TariMiner,
                vec![
                    (GpuMinerType::TariMiner, Ok(vec![tariminer_gpu.clone()])),
                    (GpuMinerType::LolMiner, Ok(vec![lolminer_gpu])),
                ],
            )
            .expect("both miners detected devices");

        assert_eq!(manager.detected_devices(), &[tariminer_gpu]);
    }

    #[tokio::test]
    async fn miner_whose_every_device_is_refused_is_unhealthy_and_falls_back_to_usable_sibling() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        manager
            .load_miner(GpuMinerType::TariMiner, true, None)
            .await;

        let refused_by_lolminer = test_device(
            "NVIDIA GeForce RTX 5090",
            Some(false),
            Some("Unsupported device or driver version."),
        );
        let usable_on_tariminer = test_device("NVIDIA GeForce RTX 5090", None, None);
        manager
            .apply_detection_results(
                &GpuMinerType::LolMiner,
                vec![
                    (
                        GpuMinerType::TariMiner,
                        Ok(vec![usable_on_tariminer.clone()]),
                    ),
                    (GpuMinerType::LolMiner, Ok(vec![refused_by_lolminer])),
                ],
            )
            .expect("TariMiner supports the GPU");

        assert!(!manager.available_miners[&GpuMinerType::LolMiner].is_healthy);
        assert_eq!(
            manager.available_miners[&GpuMinerType::LolMiner]
                .last_error
                .as_deref(),
            Some("Unsupported device or driver version.")
        );
        assert!(manager.available_miners[&GpuMinerType::TariMiner].is_healthy);
        assert_eq!(
            resolve_selected_miner(&GpuMinerType::LolMiner, &manager.available_miners),
            Some(GpuMinerType::TariMiner)
        );
        assert_eq!(manager.detected_devices(), &[usable_on_tariminer]);
    }

    #[tokio::test]
    async fn refused_devices_are_still_reported_when_no_miner_can_mine() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        manager
            .load_miner(GpuMinerType::TariMiner, true, None)
            .await;

        let refused_igpu = test_device(
            "AMD Radeon (TM) Graphics",
            Some(false),
            Some("Unsupported device or driver version."),
        );
        manager
            .apply_detection_results(
                &GpuMinerType::LolMiner,
                vec![
                    (
                        GpuMinerType::TariMiner,
                        Err(anyhow::anyhow!("No supported GPU devices found")),
                    ),
                    (GpuMinerType::LolMiner, Ok(vec![refused_igpu.clone()])),
                ],
            )
            .expect("hardware enumeration succeeded even though C29 was refused");

        assert!(!manager.has_healthy_miner());
        assert_eq!(manager.detected_devices(), &[refused_igpu]);
    }

    #[tokio::test]
    async fn all_miners_failing_detection_clears_stale_devices_and_errors() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        manager.detected_devices = vec![test_device("Stale GPU", Some(true), None)];

        let result = manager.apply_detection_results(
            &GpuMinerType::LolMiner,
            vec![(
                GpuMinerType::LolMiner,
                Err(anyhow::anyhow!("No supported GPU devices found")),
            )],
        );

        assert!(result.is_err());
        assert!(manager.detected_devices().is_empty());
        assert!(!manager.has_healthy_miner());
    }

    #[tokio::test]
    async fn switching_miners_updates_detected_devices_and_marks_all_refused_miner_unhealthy() {
        let mut manager = GpuManager::new();
        manager.load_miner(GpuMinerType::LolMiner, true, None).await;
        manager
            .load_miner(GpuMinerType::TariMiner, false, Some("crashed".to_string()))
            .await;

        let tariminer_gpu = test_device("NVIDIA GeForce RTX 5090", None, None);
        assert!(
            !manager
                .apply_switched_miner_devices(GpuMinerType::TariMiner, vec![tariminer_gpu.clone()])
        );

        assert_eq!(*manager.selected_miner(), GpuMinerType::TariMiner);
        assert_eq!(manager.detected_devices(), &[tariminer_gpu]);
        // A runtime crash latch stays clear only once the miner actually mines (`handle_healthy_miner`).
        assert!(!manager.available_miners[&GpuMinerType::TariMiner].is_healthy);

        let refused_gpu = test_device(
            "NVIDIA GeForce RTX 5090",
            Some(false),
            Some("Unsupported device or driver version."),
        );
        assert!(
            manager.apply_switched_miner_devices(GpuMinerType::LolMiner, vec![refused_gpu.clone()])
        );

        assert_eq!(*manager.selected_miner(), GpuMinerType::LolMiner);
        assert_eq!(manager.detected_devices(), &[refused_gpu]);
        assert!(!manager.available_miners[&GpuMinerType::LolMiner].is_healthy);
        assert_eq!(
            manager.available_miners[&GpuMinerType::LolMiner]
                .last_error
                .as_deref(),
            Some("Unsupported device or driver version.")
        );
    }
}
