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

use crate::ab_test_selector::ABTestSelector;
use crate::node::node_manager::NodeType;
use crate::node::utils::SyncProgressInfo;
use crate::process_adapter::{HandleUnhealthyResult, HealthStatus, StatusMonitor};
use crate::{LOG_TARGET_APP_LOGIC, LOG_TARGET_STATUSES};
use anyhow::{Error, anyhow};
use async_trait::async_trait;
use chrono::{NaiveDateTime, TimeZone, Utc};
use futures::StreamExt;
use log::{error, info, warn};
use minotari_node_grpc_client::grpc::{
    Empty, GetNetworkStateRequest, ListHeadersRequest, SyncProgressResponse, SyncState,
};
use minotari_node_grpc_client::{BaseNodeGrpcClient, GrpcClientConfig};
use minotari_node_wallet_client::BaseNodeWalletClient;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::{Duration, SystemTime};
use tari_common::configuration::Network;
use tari_crypto::ristretto::RistrettoPublicKey;
use tari_shutdown::ShutdownSignal;
use tari_transaction_components::consensus::ConsensusManager;
use tari_transaction_components::tari_amount::MicroMinotari;
use tari_utilities::ByteArray;
use tari_utilities::epoch_time::EpochTime;
use tari_utilities::hex::Hex;
use tokio::fs;
use tokio::sync::watch;
use tokio::time::timeout;
use url::Url;

use crate::network_utils::{
    NetworkExt, get_best_block_from_block_scan, get_block_info_from_block_scan,
};

const STALLED_BLOCK_TIMEOUT_SECS: u64 = 15 * 60;

#[async_trait]
pub trait NodeAdapter {
    fn get_grpc_address(&self) -> Option<(String, u16)>;
    fn set_grpc_address(&mut self, grpc_address: String) -> Result<(), anyhow::Error>;
    fn get_service(&self) -> Option<NodeAdapterService>;
    async fn get_connection_details(
        &self,
    ) -> Result<(Option<RistrettoPublicKey>, String), anyhow::Error>;
    fn get_http_api_url(&self) -> String;
    fn use_tor(&mut self, use_tor: bool);
    fn set_tor_control_port(&mut self, tor_control_port: Option<u16>, cookie_path: Option<PathBuf>);
    fn set_ab_group(&mut self, ab_group: ABTestSelector);
}

#[derive(Debug, Clone)]
pub(crate) struct NodeAdapterService {
    connection_address: String,
    http_address: String,
    network: Network,
    required_sync_peers: u32,
    consensus_manager: ConsensusManager,
}

/// Remote nodes don't expose sync progress over HTTP: report Done once the node
/// says it's synced, otherwise Startup so the setup screen keeps waiting.
fn remote_sync_progress(best_block_height: Option<u64>, is_synced: bool) -> SyncProgressResponse {
    let tip_height = best_block_height.unwrap_or_default();
    if best_block_height.is_some() && is_synced {
        SyncProgressResponse {
            tip_height,
            local_height: tip_height,
            state: SyncState::Done as i32,
            short_desc: "".to_string(),
            initial_connected_peers: 1,
        }
    } else {
        SyncProgressResponse {
            tip_height,
            local_height: 0,
            state: SyncState::Startup as i32,
            short_desc: "".to_string(),
            initial_connected_peers: 0,
        }
    }
}

/// Extracts `(initial_sync_achieved, best_block_height)` from a local gRPC `TipInfoResponse`.
fn local_tip_sync_state(
    tip: &minotari_node_grpc_client::grpc::TipInfoResponse,
) -> (bool, Option<u64>) {
    (
        tip.initial_sync_achieved,
        tip.metadata.as_ref().map(|meta| meta.best_block_height),
    )
}

/// Whether `wait_synced` has reached initial sync for a given network mode, tip height and progress.
fn is_sync_complete(
    solo_network: bool,
    initial_sync_achieved: bool,
    best_block_height: Option<u64>,
    sync_percentage: f64,
) -> bool {
    if solo_network {
        best_block_height.is_some_and(|height| height > 0)
    } else {
        initial_sync_achieved
            && best_block_height.is_some_and(|height| height > 0 && sync_percentage >= 1.0)
    }
}

impl NodeAdapterService {
    pub fn new(
        connection_address: String,
        http_address: String,
        network: Network,
        required_sync_peers: u32,
        consensus_manager: ConsensusManager,
    ) -> Self {
        Self {
            connection_address,
            http_address,
            network,
            required_sync_peers,
            consensus_manager,
        }
    }

    /// A solo network (e.g. LocalNet) has no peers and no external block explorer.
    /// The node is considered synced as soon as it is ready.
    pub fn is_solo_network(&self) -> bool {
        self.network.is_solo_network()
    }

    pub async fn get_network_state(
        &self,
        remote: bool,
    ) -> Result<BaseNodeStatus, NodeStatusMonitorError> {
        let http_address: Url = self
            .http_address
            .parse()
            .map_err(|e| anyhow::anyhow!("base node URL is invalid:{e}"))?;
        let http_client =
            minotari_node_wallet_client::http::Client::new(http_address.clone(), http_address);

        let tip = http_client.get_tip_info().await?;

        let block_height = tip
            .metadata
            .as_ref()
            .map(|m| m.best_block_height())
            .unwrap_or(0);
        let block_time = tip.metadata.as_ref().map(|m| m.timestamp()).unwrap_or(0);
        let block_reward = self.consensus_manager.get_block_reward_at(block_height);
        let (readiness_status, num_connections) = if remote {
            let status = if tip.is_synced {
                ReadinessStatus::READY
            } else {
                ReadinessStatus::NOT_READY
            };
            (status, 1)
        } else {
            let mut grpc_client =
                BaseNodeGrpcClient::connect(&self.connection_address, &GrpcClientConfig::default())
                    .await
                    .map_err(|_| NodeStatusMonitorError::NodeNotStarted)?;
            let res = grpc_client
                .get_network_state(GetNetworkStateRequest {})
                .await
                .map_err(|e| NodeStatusMonitorError::UnknownError(e.into()))?;
            let res = res.into_inner();
            let status = res
                .readiness_status
                .map(|s| s.into())
                .unwrap_or(ReadinessStatus::NOT_READY);
            (status, res.num_connections)
        };
        let is_synced =
            (!remote && self.is_solo_network() && readiness_status.is_ready()) || tip.is_synced;
        Ok(BaseNodeStatus {
            block_reward,
            block_height,
            block_time,
            is_synced,
            num_connections,
            readiness_status,
        })
    }

    pub async fn get_historical_blocks(
        &self,
        heights: Vec<u64>,
    ) -> Result<Vec<(u64, String)>, Error> {
        let address: Url = self
            .http_address
            .parse()
            .map_err(|e| anyhow::anyhow!("base node URL is invalid:{e}"))?;
        let client = minotari_node_wallet_client::http::Client::new(address.clone(), address);

        let mut blocks: Vec<(u64, String)> = Vec::new();
        for height in heights {
            if let Some(header) = client.get_header_by_height(height).await? {
                blocks.push((height, header.hash.to_hex()));
            };
        }
        Ok(blocks)
    }

    pub async fn get_recent_block_stats(&self, limit: u64) -> Result<Vec<LocalBlockStats>, Error> {
        let limit = limit.min(100);
        let mut grpc_client =
            BaseNodeGrpcClient::connect(&self.connection_address, &GrpcClientConfig::default())
                .await
                .map_err(|e| anyhow!("Failed to connect to gRPC: {e}"))?;

        let request = ListHeadersRequest {
            from_height: 0,
            num_headers: limit,
            sorting: 0, // SORTING_DESC (newest first)
        };

        let response = grpc_client
            .list_headers(request)
            .await
            .map_err(|e| anyhow!("Failed to list headers: {e}"))?;

        let mut stream = response.into_inner();
        let mut stats = Vec::new();

        while let Some(header_resp) = stream.next().await {
            let header_resp = header_resp.map_err(|e| anyhow!("Stream error: {e}"))?;
            let header = header_resp
                .header
                .ok_or_else(|| anyhow!("Missing header in response"))?;

            let pow_algo = header
                .pow
                .map(|p| match p.pow_algo {
                    0 => "RandomX".to_string(),
                    1 => "Sha3x".to_string(),
                    2 => "RandomXT".to_string(),
                    3 => "Cuckaroo".to_string(),
                    _ => "Unknown".to_string(),
                })
                .unwrap_or_else(|| "Unknown".to_string());

            let reward_micro = MicroMinotari(header_resp.reward);
            let reward_xtm = reward_micro.as_u64() as f64 / 1_000_000.0;
            let total_coinbase_xtm = format!("{reward_xtm:.6}");

            stats.push(LocalBlockStats {
                height: header.height,
                total_coinbase_xtm,
                num_coinbases: 1, // Approximation: ListHeaders doesn't provide coinbase counts
                num_outputs_no_coinbases: u64::from(header_resp.num_transactions.saturating_sub(1)),
                num_inputs: 0, // Not available from header-only data (ListHeaders)
                pow_algo,
                timestamp: header.timestamp,
            });
        }

        Ok(stats)
    }

    pub async fn get_identity(&self) -> Result<NodeIdentity, Error> {
        let mut client =
            BaseNodeGrpcClient::connect(&self.connection_address, &GrpcClientConfig::default())
                .await?;
        let id = client.identify(Empty {}).await?;
        let res = id.into_inner();

        Ok(NodeIdentity {
            public_key: Some(
                RistrettoPublicKey::from_canonical_bytes(&res.public_key)
                    .map_err(|e| anyhow!(e.to_string()))?,
            ),
            public_addresses: res.public_addresses,
        })
    }

    pub async fn wait_synced(
        &self,
        progress_params_tx: &watch::Sender<HashMap<String, String>>,
        progress_percentage_tx: &watch::Sender<f64>,
        shutdown_signal: ShutdownSignal,
        remote: bool,
    ) -> Result<u64, NodeStatusMonitorError> {
        let mut grpc_client = if remote {
            None
        } else {
            Some(
                BaseNodeGrpcClient::connect(&self.connection_address, &GrpcClientConfig::default())
                    .await
                    .map_err(|_e| NodeStatusMonitorError::NodeNotStarted)?,
            )
        };

        let http_address: Url = self
            .http_address
            .parse()
            .map_err(|e| anyhow::anyhow!("base node URL is invalid:{e}"))?;
        let http_client =
            minotari_node_wallet_client::http::Client::new(http_address.clone(), http_address);

        loop {
            if shutdown_signal.is_triggered() {
                return Ok(0);
            }

            let (initial_sync_achieved, best_block_height) = if remote {
                let tip = http_client.get_tip_info().await?;
                (
                    tip.is_synced,
                    tip.metadata.as_ref().map(|meta| meta.best_block_height()),
                )
            } else {
                let client = grpc_client.as_mut().expect("Should have a client here");

                // if we are running local, we want to connect to the grpc, as it runs the pre-service if the base node is migrating
                let tip = client
                    .get_tip_info(Empty {})
                    .await
                    .map_err(|e| NodeStatusMonitorError::UnknownError(e.into()))?
                    .into_inner();
                local_tip_sync_state(&tip)
            };

            let sync_progress = if remote {
                remote_sync_progress(best_block_height, initial_sync_achieved)
            } else {
                let client = grpc_client.as_mut().expect("Should have a client here");
                let sync = client
                    .get_sync_progress(Empty {})
                    .await
                    .map_err(|e| NodeStatusMonitorError::UnknownError(e.into()))?;
                sync.into_inner()
            };
            let sync_info =
                SyncProgressInfo::from_sync_progress(&sync_progress, self.required_sync_peers);

            progress_percentage_tx.send(sync_info.percentage).ok();
            progress_params_tx.send(sync_info.progress_params).ok();

            if is_sync_complete(
                self.is_solo_network(),
                initial_sync_achieved,
                best_block_height,
                sync_info.percentage,
            ) {
                info!(target: LOG_TARGET_APP_LOGIC, "Initial sync achieved");
                return Ok(best_block_height.unwrap_or(0));
            }

            tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
        }
    }

    pub async fn list_connected_peers(&self) -> Result<Vec<String>, anyhow::Error> {
        let mut client =
            BaseNodeGrpcClient::connect(&self.connection_address, &GrpcClientConfig::default())
                .await?;
        let peers_list = client
            .list_connected_peers(Empty {})
            .await
            .map_err(|e| anyhow::anyhow!("Error list_connected_peers: {}", e))?
            .into_inner()
            .connected_peers;

        let connected_peers = peers_list
            .iter()
            .filter_map(|peer| {
                // A peer record from the node's gRPC can carry an empty address
                // list; skip it rather than index [0] and panic the command task.
                let address = peer.addresses.first()?;
                let since = NaiveDateTime::parse_from_str(
                    address.last_seen.as_str(),
                    "%Y-%m-%d %H:%M:%S%.f",
                )
                .ok()?;
                let since = Utc.from_utc_datetime(&since);
                let duration = SystemTime::now()
                    .duration_since(since.into())
                    .unwrap_or_default();
                (duration.as_secs() < 60).then(|| address.address.to_hex())
            })
            .collect::<Vec<String>>();

        Ok(connected_peers)
    }

    pub async fn check_if_is_orphan_chain(&self) -> Result<bool, anyhow::Error> {
        if self.is_solo_network() {
            return Ok(false);
        }
        let block_scan_tip = get_best_block_from_block_scan(self.network).await?;
        let heights: Vec<u64> = vec![
            block_scan_tip.saturating_sub(50),
            block_scan_tip.saturating_sub(100),
            block_scan_tip.saturating_sub(200),
        ];
        let mut block_scan_blocks: Vec<(u64, String)> = vec![];

        for height in &heights {
            let block_scan_block = get_block_info_from_block_scan(self.network, height).await?;
            block_scan_blocks.push(block_scan_block);
        }

        let local_blocks = self.get_historical_blocks(heights).await?;
        for block_scan_block in &block_scan_blocks {
            if !local_blocks
                .iter()
                .any(|local_block| block_scan_block.1 == local_block.1)
            {
                let local_block = local_blocks.iter().find(|b| b.0 == block_scan_block.0);
                error!(target: LOG_TARGET_STATUSES, "Miner is stuck on orphan chain. Block at height: {} and hash: {} does not exist locally", block_scan_block.0, block_scan_block.1);
                if let Some(local_block) = local_block {
                    error!(target: LOG_TARGET_STATUSES, "Local block at height: {} and hash: {}", local_block.0, local_block.1);
                }
                return Ok(true);
            }
        }

        Ok(false)
    }
}

#[derive(Clone)]
pub(crate) struct NodeStatusMonitor {
    node_type: NodeType,
    node_service: NodeAdapterService,
    status_broadcast: watch::Sender<BaseNodeStatus>,
    last_block_time: Arc<AtomicU64>,
    base_path: Option<PathBuf>,
}

impl NodeStatusMonitor {
    pub fn new(
        node_type: NodeType,
        node_service: NodeAdapterService,
        status_broadcast: watch::Sender<BaseNodeStatus>,
        last_block_time: Arc<AtomicU64>,
        base_path: Option<PathBuf>,
    ) -> Self {
        Self {
            node_type,
            node_service,
            status_broadcast,
            last_block_time,
            base_path,
        }
    }
}

#[async_trait]
impl StatusMonitor for NodeStatusMonitor {
    async fn check_health(&self, uptime: Duration, timeout_duration: Duration) -> HealthStatus {
        let remote = self.node_type.is_remote();
        match timeout(
            timeout_duration,
            self.node_service.get_network_state(remote),
        )
        .await
        {
            Ok(res) => match res {
                Ok(status) => {
                    let _res = self.status_broadcast.send(status);
                    if status.readiness_status.is_initializing() {
                        info!(
                            "{:?} Node Health Check: Not ready yet | status: {:?}",
                            self.node_type,
                            status.clone()
                        );
                        return HealthStatus::Initializing;
                    }

                    if status.num_connections == 0 && !self.node_service.is_solo_network() {
                        warn!(
                            "{:?} Node Health Check Warning: No connections | status: {:?}",
                            self.node_type,
                            status.clone()
                        );
                        return HealthStatus::WarningWithReason("No peers connected".to_string());
                    }

                    if self
                        .last_block_time
                        .load(std::sync::atomic::Ordering::SeqCst)
                        == status.block_time
                    {
                        if !self.node_service.is_solo_network()
                            && uptime.as_secs() > STALLED_BLOCK_TIMEOUT_SECS
                            && EpochTime::now()
                                .checked_sub(EpochTime::from_secs_since_epoch(status.block_time))
                                .unwrap_or(EpochTime::from(0))
                                .as_u64()
                                > STALLED_BLOCK_TIMEOUT_SECS
                        {
                            warn!(target: LOG_TARGET_STATUSES, "Base node height has not changed in 15 minutes");

                            let mut stalled_status = status;
                            stalled_status.is_synced = false;
                            stalled_status.readiness_status = ReadinessStatus::NOT_READY;
                            let _ = self.status_broadcast.send(stalled_status);

                            return HealthStatus::UnhealthyWithReason(
                                "Block time stalled for 15 minutes".to_string(),
                            );
                        }
                    } else {
                        self.last_block_time
                            .store(status.block_time, std::sync::atomic::Ordering::SeqCst);
                    }
                    HealthStatus::Healthy
                }
                Err(e) => {
                    warn!(
                        "{:?} Node Health Check Error: checking base node status: {:?}",
                        self.node_type, e
                    );
                    HealthStatus::UnhealthyWithReason(format!("get_network_state failed: {}", e))
                }
            },
            Err(e) => {
                warn!(
                    "{:?} Node Health Check (get_network_state) error: {:?}",
                    self.node_type, e
                );

                let mut stale_status = *self.status_broadcast.borrow();
                stale_status.is_synced = false;
                stale_status.readiness_status = ReadinessStatus::NOT_READY;
                let _ = self.status_broadcast.send(stale_status);

                match self.node_service.get_identity().await {
                    Ok(identity) => {
                        info!(target: LOG_TARGET_STATUSES, "{:?} Node checking base node identity success: {:?}", self.node_type, identity);
                        return HealthStatus::WarningWithReason(
                            "get_network_state timed out, but identity succeeded".to_string(),
                        );
                    }
                    Err(e) => {
                        warn!(
                            "{:?} Node Health Check Error: checking base node identity: {:?}",
                            self.node_type, e
                        );
                        return HealthStatus::UnhealthyWithReason(format!(
                            "Both network state and identity timed out: {}",
                            e
                        ));
                    }
                }
            }
        }
    }

    async fn handle_unhealthy(
        &self,
        _duration_since_last_healthy_status: Duration,
    ) -> Result<HandleUnhealthyResult, anyhow::Error> {
        if self.node_type == NodeType::Remote {
            // Do not clear local node files for remote nodes
            return Ok(HandleUnhealthyResult::Continue);
        }

        if let Some(ref base_path) = self.base_path {
            let node_network_dir = base_path
                .join("node")
                .join(Network::get_current().to_string().to_lowercase());
            for dir in node_unhealthy_cleanup_dirs(&node_network_dir) {
                let _unused = fs::remove_dir_all(dir).await;
            }
        }

        Ok(HandleUnhealthyResult::Continue)
    }
}

/// Directories the local node may drop when it is restarted after a failed health check.
///
/// `tor-data` is deliberately absent: it is the external Tor process's DataDirectory and holds
/// `control_auth_cookie`. Tor is not restarted with the node, so deleting it leaves a running Tor
/// whose control port still advertises cookie auth while the cookie file is gone; the restarted
/// node then cannot read `control_auth=cookie=@<path>` and exits again.
fn node_unhealthy_cleanup_dirs(node_network_dir: &Path) -> [PathBuf; 3] {
    [
        node_network_dir.join("peer_db"),
        node_network_dir.join("libtor"),
        node_network_dir.join("config"),
    ]
}

#[derive(Clone, Debug, Serialize)]
pub struct NodeIdentity {
    pub public_key: Option<RistrettoPublicKey>,
    pub public_addresses: Vec<String>,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub struct MigrationProgress {
    pub current_block: u64,
    pub total_blocks: u64,
    pub progress_percentage: f64,
    pub current_db_version: u64,
    pub target_db_version: u64,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub enum ReadinessStatus {
    State(i32),
    Migration(MigrationProgress),
}

impl ReadinessStatus {
    // Constants for all state variants - updated to match new values
    pub const NOT_READY: Self = Self::State(0);
    pub const STARTING_UP: Self = Self::State(1);
    pub const DATABASE_INITIALIZING: Self = Self::State(10);
    pub const RECOVERING_PREPARING: Self = Self::State(20);
    pub const RECOVERING_REBUILDING: Self = Self::State(21);
    pub const RECOVERING_REBUILDING_DATABASE: Self = Self::State(22);
    pub const BUILDING_CONTEXT_BLOCKCHAIN: Self = Self::State(32);
    pub const BUILDING_CONTEXT_BOOTSTRAP: Self = Self::State(34);
    pub const READY: Self = Self::State(100);

    /// Check if the node is ready
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::State(100))
    }

    /// Check if the node is not ready
    pub fn is_initializing(&self) -> bool {
        !self.is_ready()
    }

    /// Get the raw i32 value for state, or a representative value for migration
    pub fn as_i32(&self) -> i32 {
        match self {
            Self::State(value) => *value,
            Self::Migration(_) => 50, // Representative value for migration
        }
    }

    /// Get a human-readable status string
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::State(0) => "Not Ready",
            Self::State(1) => "Starting Up",
            Self::State(10) => "Database Initializing",
            Self::State(20) => "Recovering - Preparing",
            Self::State(21) => "Recovering - Rebuilding",
            Self::State(22) => "Recovering - Rebuilding Database",
            Self::State(32) => "Building Context - Blockchain",
            Self::State(34) => "Building Context - Bootstrap",
            Self::State(100) => "Ready",
            Self::State(_) => "Unknown State",
            Self::Migration(_) => "Migrating Database",
        }
    }
}

impl From<minotari_node_grpc_client::grpc::ReadinessStatus> for ReadinessStatus {
    fn from(status: minotari_node_grpc_client::grpc::ReadinessStatus) -> Self {
        if let Some(status_oneof) = status.status {
            match status_oneof {
                minotari_node_grpc_client::grpc::readiness_status::Status::State(state) => {
                    Self::State(state)
                }
                minotari_node_grpc_client::grpc::readiness_status::Status::Migration(migration) => {
                    Self::Migration(MigrationProgress {
                        current_block: migration.current_block,
                        total_blocks: migration.total_blocks,
                        progress_percentage: migration.progress_percentage,
                        current_db_version: migration.current_db_version,
                        target_db_version: migration.target_db_version,
                    })
                }
            }
        } else {
            Self::NOT_READY
        }
    }
}

impl From<i32> for ReadinessStatus {
    fn from(value: i32) -> Self {
        Self::State(value)
    }
}

impl From<ReadinessStatus> for minotari_node_grpc_client::grpc::ReadinessStatus {
    fn from(status: ReadinessStatus) -> Self {
        let status_oneof = match status {
            ReadinessStatus::State(state_value) => {
                minotari_node_grpc_client::grpc::readiness_status::Status::State(state_value)
            }
            ReadinessStatus::Migration(migration) => {
                let migration_proto = minotari_node_grpc_client::grpc::MigrationProgress {
                    current_block: migration.current_block,
                    total_blocks: migration.total_blocks,
                    progress_percentage: migration.progress_percentage,
                    current_db_version: migration.current_db_version,
                    target_db_version: migration.target_db_version,
                    phase: minotari_node_grpc_client::grpc::MigrationPhase::Unspecified as i32,
                };
                minotari_node_grpc_client::grpc::readiness_status::Status::Migration(
                    migration_proto,
                )
            }
        };

        minotari_node_grpc_client::grpc::ReadinessStatus {
            status: Some(status_oneof),
            timestamp: 0, // Default timestamp value
        }
    }
}

impl ReadinessStatus {
    /// Get detailed status information including migration progress
    pub fn detailed_str(&self) -> String {
        match self {
            Self::State(0) => "Not Ready".to_string(),
            Self::State(1) => "Starting Up".to_string(),
            Self::State(10) => "Database Initializing".to_string(),
            Self::State(20) => "Recovering - Preparing".to_string(),
            Self::State(21) => "Recovering - Rebuilding".to_string(),
            Self::State(22) => "Recovering - Rebuilding Database".to_string(),
            Self::State(32) => "Building Context - Blockchain".to_string(),
            Self::State(34) => "Building Context - Bootstrap".to_string(),
            Self::State(100) => "Ready".to_string(),
            Self::State(value) => format!("Unknown State ({value})"),
            Self::Migration(progress) => {
                format!(
                    "Migrating DB v{} -> v{} ({:.1}% - {}/{})",
                    progress.current_db_version,
                    progress.target_db_version,
                    progress.progress_percentage,
                    progress.current_block,
                    progress.total_blocks
                )
            }
        }
    }

    /// Get migration progress if status is migrating
    pub fn migration_progress(&self) -> Option<&MigrationProgress> {
        match self {
            Self::Migration(progress) => Some(progress),
            _ => None,
        }
    }
}

impl std::fmt::Display for ReadinessStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.detailed_str())
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct LocalBlockStats {
    pub height: u64,
    pub total_coinbase_xtm: String,
    pub num_coinbases: u64,
    pub num_outputs_no_coinbases: u64,
    pub num_inputs: u64,
    pub pow_algo: String,
    pub timestamp: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub(crate) struct BaseNodeStatus {
    pub block_reward: MicroMinotari,
    pub block_height: u64,
    pub block_time: u64,
    pub is_synced: bool,
    pub num_connections: u64,
    pub readiness_status: ReadinessStatus,
}

impl Default for BaseNodeStatus {
    fn default() -> Self {
        Self {
            block_reward: MicroMinotari(0),
            block_height: 0,
            block_time: 0,
            is_synced: false,
            num_connections: 0,
            readiness_status: ReadinessStatus::NOT_READY,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum NodeStatusMonitorError {
    #[error("Unknown error: {0}")]
    UnknownError(#[from] anyhow::Error),
    #[error("Node not started")]
    NodeNotStarted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use minotari_node_grpc_client::grpc::{MetaData, TipInfoResponse};

    #[test]
    fn remote_not_synced_reports_startup() {
        for height in [None, Some(100)] {
            let progress = remote_sync_progress(height, false);
            assert_eq!(progress.state, SyncState::Startup as i32);
            assert_eq!(progress.local_height, 0);
        }
        let progress = remote_sync_progress(None, true);
        assert_eq!(progress.state, SyncState::Startup as i32);
    }

    #[test]
    fn remote_synced_reports_done_at_full_progress() {
        let progress = remote_sync_progress(Some(100), true);
        assert_eq!(progress.state, SyncState::Done as i32);
        assert_eq!(progress.local_height, 100);
        let info = SyncProgressInfo::from_sync_progress(&progress, 1);
        assert!(info.percentage >= 1.0);
    }

    #[test]
    fn local_tip_with_zero_difficulty_completes_sync_once_progress_reaches_done() {
        let tip = TipInfoResponse {
            metadata: Some(MetaData {
                best_block_height: 100,
                accumulated_difficulty: Vec::new(),
                ..Default::default()
            }),
            initial_sync_achieved: true,
            base_node_state: 0,
            failed_checkpoints: false,
        };
        let (initial_sync_achieved, best_block_height) = local_tip_sync_state(&tip);
        assert!(initial_sync_achieved);
        assert_eq!(best_block_height, Some(100));

        let startup_progress = SyncProgressResponse {
            tip_height: 100,
            local_height: 50,
            state: SyncState::Block as i32,
            short_desc: String::new(),
            initial_connected_peers: 1,
        };
        let startup_info = SyncProgressInfo::from_sync_progress(&startup_progress, 1);
        assert!(!is_sync_complete(
            false,
            initial_sync_achieved,
            best_block_height,
            startup_info.percentage
        ));

        let done_progress = SyncProgressResponse {
            tip_height: 100,
            local_height: 100,
            state: SyncState::Done as i32,
            short_desc: String::new(),
            initial_connected_peers: 1,
        };
        let done_info = SyncProgressInfo::from_sync_progress(&done_progress, 1);
        assert!(is_sync_complete(
            false,
            initial_sync_achieved,
            best_block_height,
            done_info.percentage
        ));
        assert!(!is_sync_complete(
            false,
            false,
            best_block_height,
            done_info.percentage
        ));
    }

    #[tokio::test]
    async fn unhealthy_cleanup_drops_node_state_but_keeps_tor_data() {
        let temp = tempfile::tempdir().expect("tempdir");
        let node_network_dir = temp.path().join("node").join("mainnet");
        for dir in node_unhealthy_cleanup_dirs(&node_network_dir) {
            std::fs::create_dir_all(&dir).expect("create node state dir");
            std::fs::write(dir.join("state"), b"x").expect("write node state file");
        }
        let tor_data = temp.path().join("tor-data");
        std::fs::create_dir_all(&tor_data).expect("create tor-data");
        let cookie = tor_data.join("control_auth_cookie");
        std::fs::write(&cookie, [0xab; 32]).expect("write cookie");

        for dir in node_unhealthy_cleanup_dirs(&node_network_dir) {
            let _unused = fs::remove_dir_all(dir).await;
        }

        assert!(cookie.exists(), "tor-data/control_auth_cookie must survive");
        assert!(!node_network_dir.join("peer_db").exists());
        assert!(!node_network_dir.join("libtor").exists());
        assert!(!node_network_dir.join("config").exists());
    }

    #[test]
    fn local_solo_network_completes_sync_as_soon_as_tip_height_is_positive() {
        let genesis_tip = TipInfoResponse {
            metadata: Some(MetaData {
                best_block_height: 0,
                ..Default::default()
            }),
            initial_sync_achieved: false,
            base_node_state: 0,
            failed_checkpoints: false,
        };
        let (synced, height) = local_tip_sync_state(&genesis_tip);
        assert!(!is_sync_complete(true, synced, height, 0.0));
        assert!(!is_sync_complete(true, false, None, 0.0));

        let mined_tip = TipInfoResponse {
            metadata: Some(MetaData {
                best_block_height: 1,
                ..Default::default()
            }),
            initial_sync_achieved: false,
            base_node_state: 0,
            failed_checkpoints: false,
        };
        let (synced, height) = local_tip_sync_state(&mined_tip);
        assert!(is_sync_complete(true, synced, height, 0.0));
    }
}
