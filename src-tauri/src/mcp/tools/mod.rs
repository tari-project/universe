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

pub mod chain;
#[cfg(test)]
mod chain_test;
pub mod mining;
pub mod scheduler;
pub mod transaction;
pub mod wallet;

use std::sync::Arc;
use std::time::Instant;

use log::info;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::*;
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::LOG_TARGET_APP_LOGIC;
use crate::configs::config_mcp::ConfigMcp;
use crate::configs::trait_config::ConfigImpl;
use crate::mcp::audit::{AuditEntry, AuditLog, AuditStatus};
use crate::node::node_adapter::BaseNodeStatus;

#[derive(Clone)]
pub struct TariMcpHandler {
    tool_router: ToolRouter<Self>,
    node_status_rx: Arc<watch::Receiver<BaseNodeStatus>>,
    request_cancel: CancellationToken,
}

// rmcp 2.0's `#[tool_handler]` defaults to rebuilding the router via
// `Self::tool_router()`; point it at the prebuilt field by reference so it's
// constructed once and borrowed per request (and to keep the `tool_router`
// field live). ToolRouter::{call,list_all,get} all take `&self`. The parens
// are required: the macro expands `#router.call(..)`, so a bare
// `&self.tool_router` would bind `&` to the call result, not the field.
#[tool_handler(router = (&self.tool_router))]
impl ServerHandler for TariMcpHandler {
    fn get_info(&self) -> ServerInfo {
        // rmcp 2.0 marked ServerInfo (InitializeResult) and Implementation as
        // #[non_exhaustive], so they must be built via constructors + `with_*`
        // setters rather than struct literals.
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_protocol_version(ProtocolVersion::V_2025_03_26)
            .with_server_info(
                Implementation::new("tari-universe", env!("CARGO_PKG_VERSION"))
                    .with_title("Tari Universe MCP Server")
                    .with_description(
                        "MCP server for controlling mining, querying wallet state, and reading chain data.",
                    ),
            )
            .with_instructions(
                "Tari Universe MCP server. Available tool categories: mining (start/stop/mode), wallet (address/balance), chain (block height/sync status), and scheduler (scheduled mining events). Use get_mining_status, get_wallet_address, and get_chain_status to get an overview.",
            )
    }
}

#[derive(Deserialize, JsonSchema)]
struct StartStopMiningParams {
    /// Start/stop CPU mining. Defaults to true if neither cpu nor gpu is specified.
    cpu: Option<bool>,
    /// Start/stop GPU mining. Defaults to true if neither cpu nor gpu is specified.
    gpu: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct SetMiningModeParams {
    /// Mining mode name: Eco, Turbo, Ludicrous, or Custom
    mode: String,
}

#[derive(Deserialize, JsonSchema)]
struct GetTransactionHistoryParams {
    /// Maximum number of transactions to return. Defaults to 20.
    limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct ScheduleMiningWindowParams {
    /// Mining mode to use during the window (e.g., Eco, Turbo, Ludicrous)
    mining_mode: String,
    /// Start hour in 12-hour format (1-12)
    start_hour: i64,
    /// Start minute (0-55 in steps of 5, defaults to 0)
    start_minute: Option<i64>,
    /// Start time period: "AM" or "PM"
    start_period: String,
    /// End hour in 12-hour format (1-12)
    end_hour: i64,
    /// End minute (0-55 in steps of 5, defaults to 0)
    end_minute: Option<i64>,
    /// End time period: "AM" or "PM"
    end_period: String,
}

#[derive(Deserialize, JsonSchema)]
struct CancelScheduledEventParams {
    /// ID of the scheduled event to cancel
    event_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct SendTransactionParams {
    /// Tari address to send to (base58, hex, or emoji format)
    destination: String,
    /// Amount to send in XTM (e.g., "1.5")
    amount: String,
    /// Optional payment ID for the transaction
    payment_id: Option<String>,
}

impl TariMcpHandler {
    pub fn new(
        node_status_rx: Arc<watch::Receiver<BaseNodeStatus>>,
        request_cancel: CancellationToken,
    ) -> Self {
        Self {
            tool_router: Self::tool_router(),
            node_status_rx,
            request_cancel,
        }
    }

    async fn audit_tool_call(
        &self,
        tool_name: &str,
        tier: &str,
        status: AuditStatus,
        duration_ms: Option<u64>,
    ) {
        self.audit_tool_call_with_details(tool_name, tier, status, duration_ms, None)
            .await;
    }

    async fn audit_tool_call_with_details(
        &self,
        tool_name: &str,
        tier: &str,
        status: AuditStatus,
        duration_ms: Option<u64>,
        details: Option<String>,
    ) {
        let entry = AuditEntry {
            timestamp: std::time::SystemTime::now(),
            tool_name: tool_name.to_string(),
            tier: tier.to_string(),
            status,
            duration_ms,
            client_info: None,
            details,
        };
        AuditLog::record(entry).await;
    }

    async fn ensure_tier_enabled(
        &self,
        tool_name: &str,
        tier: &str,
        tier_label: &str,
    ) -> Result<(), String> {
        if Self::is_tier_enabled(tier).await {
            return Ok(());
        }
        let message = format!("{tier_label} tier is disabled");
        self.audit_tool_call_with_details(
            tool_name,
            tier,
            AuditStatus::Denied,
            Some(0),
            Some(message.clone()),
        )
        .await;
        Err(message)
    }

    async fn is_tier_enabled(tier: &str) -> bool {
        let config = ConfigMcp::content().await;
        match tier {
            "read" => *config.read_tier_enabled(),
            "control" => *config.control_tier_enabled(),
            "transaction" => *config.transactions_enabled(),
            _ => false,
        }
    }
}

fn classify_transaction_audit_status(
    result: &Result<String, transaction::TransactionError>,
) -> (AuditStatus, Option<String>) {
    match result {
        Ok(_) => (AuditStatus::Success, None),
        Err(
            err @ (transaction::TransactionError::Denied(_)
            | transaction::TransactionError::Disabled(_)
            | transaction::TransactionError::NoPinConfigured(_)
            | transaction::TransactionError::PinCancelled(_)),
        ) => (AuditStatus::Denied, Some(err.code().to_string())),
        Err(err @ transaction::TransactionError::RateLimited(_)) => {
            (AuditStatus::RateLimited, Some(err.code().to_string()))
        }
        Err(err) => (AuditStatus::Error, Some(err.code().to_string())),
    }
}

#[tool_router]
impl TariMcpHandler {
    // ==================== Mining Tools (Control tier) ====================

    /// Get the current mining status including CPU/GPU running state and mining mode.
    #[tool(
        name = "get_mining_status",
        description = "Get current mining status: CPU/GPU running state, mining mode, and enabled settings"
    )]
    async fn get_mining_status(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_mining_status", "control", "Control")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_mining_status", "control", AuditStatus::Started, None)
            .await;
        let result = mining::get_mining_status().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_mining_status",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Get the currently selected mining mode and its configuration.
    #[tool(
        name = "get_mining_mode",
        description = "Get the currently selected mining mode and its CPU/GPU usage percentages"
    )]
    async fn get_mining_mode(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_mining_mode", "control", "Control")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_mining_mode", "control", AuditStatus::Started, None)
            .await;
        let result = mining::get_mining_mode().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_mining_mode",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// List all available mining modes and their configurations.
    #[tool(
        name = "list_mining_modes",
        description = "List all available mining modes (Eco, Turbo, Ludicrous, Custom) with their CPU/GPU usage settings"
    )]
    async fn list_mining_modes(&self) -> Result<String, String> {
        self.ensure_tier_enabled("list_mining_modes", "control", "Control")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("list_mining_modes", "control", AuditStatus::Started, None)
            .await;
        let result = mining::list_mining_modes().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "list_mining_modes",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Start CPU and/or GPU mining.
    #[tool(
        name = "start_mining",
        description = "Start mining. Optionally specify cpu and/or gpu (both default to true)"
    )]
    async fn start_mining(
        &self,
        Parameters(params): Parameters<StartStopMiningParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("start_mining", "control", "Control")
            .await?;
        let start = Instant::now();
        info!(target: LOG_TARGET_APP_LOGIC, "MCP: start_mining called (cpu={:?}, gpu={:?})", params.cpu, params.gpu);
        self.audit_tool_call("start_mining", "control", AuditStatus::Started, None)
            .await;
        let result = mining::start_mining(params.cpu, params.gpu).await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "start_mining",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Stop CPU and/or GPU mining.
    #[tool(
        name = "stop_mining",
        description = "Stop mining. Optionally specify cpu and/or gpu (both default to true)"
    )]
    async fn stop_mining(
        &self,
        Parameters(params): Parameters<StartStopMiningParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("stop_mining", "control", "Control")
            .await?;
        let start = Instant::now();
        info!(target: LOG_TARGET_APP_LOGIC, "MCP: stop_mining called (cpu={:?}, gpu={:?})", params.cpu, params.gpu);
        self.audit_tool_call("stop_mining", "control", AuditStatus::Started, None)
            .await;
        let result = mining::stop_mining(params.cpu, params.gpu).await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "stop_mining",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Set the mining mode.
    #[tool(
        name = "set_mining_mode",
        description = "Switch mining mode to Eco, Turbo, Ludicrous, or Custom"
    )]
    async fn set_mining_mode(
        &self,
        Parameters(params): Parameters<SetMiningModeParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("set_mining_mode", "control", "Control")
            .await?;
        let start = Instant::now();
        info!(target: LOG_TARGET_APP_LOGIC, "MCP: set_mining_mode called (mode={})", params.mode);
        self.audit_tool_call("set_mining_mode", "control", AuditStatus::Started, None)
            .await;
        let result = mining::set_mining_mode(params.mode).await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "set_mining_mode",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Get a list of GPU devices and their status.
    #[tool(
        name = "get_gpu_devices",
        description = "List GPU devices with vendor, name, availability, and current parameters (temperature, usage)"
    )]
    async fn get_gpu_devices(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_gpu_devices", "control", "Control")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_gpu_devices", "control", AuditStatus::Started, None)
            .await;
        let result = mining::get_gpu_devices().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_gpu_devices",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    // ==================== Wallet Tools (Read tier) ====================

    /// Get the wallet's Tari address in multiple formats.
    #[tool(
        name = "get_wallet_address",
        description = "Get the wallet's Tari address in emoji, base58, and hex formats"
    )]
    async fn get_wallet_address(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_wallet_address", "read", "Read")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_wallet_address", "read", AuditStatus::Started, None)
            .await;
        let result = wallet::get_wallet_address().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_wallet_address",
            "read",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Get the wallet balance.
    #[tool(
        name = "get_wallet_balance",
        description = "Get the wallet balance: total, available, locked (reserved for in-flight sends), unconfirmed (incoming, not yet confirmed) and immature (mined, not yet spendable) amounts"
    )]
    async fn get_wallet_balance(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_wallet_balance", "read", "Read")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_wallet_balance", "read", AuditStatus::Started, None)
            .await;
        let result = wallet::get_wallet_balance().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_wallet_balance",
            "read",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Get recent transaction history.
    #[tool(
        name = "get_transaction_history",
        description = "Get recent transaction history with configurable limit"
    )]
    async fn get_transaction_history(
        &self,
        Parameters(params): Parameters<GetTransactionHistoryParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("get_transaction_history", "read", "Read")
            .await?;
        let start = Instant::now();
        self.audit_tool_call(
            "get_transaction_history",
            "read",
            AuditStatus::Started,
            None,
        )
        .await;
        let result = wallet::get_transaction_history(params.limit).await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_transaction_history",
            "read",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    // ==================== Chain Tools (Read tier) ====================

    /// Get the current chain status.
    #[tool(
        name = "get_chain_status",
        description = "Get chain status: block height, block time, block reward, sync status, peer count"
    )]
    async fn get_chain_status(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_chain_status", "read", "Read")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_chain_status", "read", AuditStatus::Started, None)
            .await;
        let status = *self.node_status_rx.borrow();
        let result = chain::get_chain_status(&status);
        let audit_status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_chain_status",
            "read",
            audit_status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Get network information.
    #[tool(
        name = "get_network_info",
        description = "Get network info: network name, sync status, connection count"
    )]
    async fn get_network_info(&self) -> Result<String, String> {
        self.ensure_tier_enabled("get_network_info", "read", "Read")
            .await?;
        let start = Instant::now();
        self.audit_tool_call("get_network_info", "read", AuditStatus::Started, None)
            .await;
        let status = *self.node_status_rx.borrow();
        let result = chain::get_network_info(&status);
        let audit_status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "get_network_info",
            "read",
            audit_status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    // ==================== Scheduler Tools (Control tier) ====================

    /// List all scheduled mining events.
    #[tool(
        name = "list_scheduled_events",
        description = "List all scheduled mining events with their timing and state"
    )]
    async fn list_scheduled_events(&self) -> Result<String, String> {
        self.ensure_tier_enabled("list_scheduled_events", "control", "Control")
            .await?;
        let start = Instant::now();
        self.audit_tool_call(
            "list_scheduled_events",
            "control",
            AuditStatus::Started,
            None,
        )
        .await;
        let result = scheduler::list_scheduled_events().await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "list_scheduled_events",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Schedule recurring daily mining during a time window, replacing the schedule managed by the UI.
    #[tool(
        name = "schedule_mining_window",
        description = "Schedule recurring daily mining during a time window (e.g., 10 PM to 6 AM in Ludicrous mode). Replaces the mining_schedule event managed by the app."
    )]
    async fn schedule_mining_window(
        &self,
        Parameters(params): Parameters<ScheduleMiningWindowParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("schedule_mining_window", "control", "Control")
            .await?;
        let start = Instant::now();
        info!(target: LOG_TARGET_APP_LOGIC, "MCP: schedule_mining_window called (id={}, mode={}, start={}:{:02} {}, end={}:{:02} {})",
            scheduler::SCHEDULER_EVENT_ID, params.mining_mode,
            params.start_hour, params.start_minute.unwrap_or(0), params.start_period,
            params.end_hour, params.end_minute.unwrap_or(0), params.end_period);
        self.audit_tool_call(
            "schedule_mining_window",
            "control",
            AuditStatus::Started,
            None,
        )
        .await;
        let result = scheduler::schedule_mining_window(scheduler::MiningWindowParams {
            mining_mode: params.mining_mode,
            start_hour: params.start_hour,
            start_minute: params.start_minute,
            start_period: params.start_period,
            end_hour: params.end_hour,
            end_minute: params.end_minute,
            end_period: params.end_period,
        })
        .await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "schedule_mining_window",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    /// Cancel a scheduled mining event.
    #[tool(
        name = "cancel_scheduled_event",
        description = "Cancel a scheduled mining event by its ID"
    )]
    async fn cancel_scheduled_event(
        &self,
        Parameters(params): Parameters<CancelScheduledEventParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("cancel_scheduled_event", "control", "Control")
            .await?;
        let start = Instant::now();
        info!(target: LOG_TARGET_APP_LOGIC, "MCP: cancel_scheduled_event called (id={})", params.event_id);
        self.audit_tool_call(
            "cancel_scheduled_event",
            "control",
            AuditStatus::Started,
            None,
        )
        .await;
        let result = scheduler::cancel_scheduled_event(params.event_id).await;
        let status = if result.is_ok() {
            AuditStatus::Success
        } else {
            AuditStatus::Error
        };
        self.audit_tool_call(
            "cancel_scheduled_event",
            "control",
            status,
            Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
        .await;
        result
    }

    // ==================== Transaction Tools (Transaction tier) ====================

    /// Send a one-sided stealth transaction to a Tari address.
    #[tool(
        name = "send_transaction",
        description = "Send XTM to a Tari address. Requires PIN confirmation via in-app dialog (120s timeout). Amount is in XTM (e.g., '1.5')"
    )]
    async fn send_transaction(
        &self,
        Parameters(params): Parameters<SendTransactionParams>,
    ) -> Result<String, String> {
        self.ensure_tier_enabled("send_transaction", "transaction", "Transaction")
            .await?;
        let start = Instant::now();
        info!(target: LOG_TARGET_APP_LOGIC, "MCP: send_transaction called");
        self.audit_tool_call(
            "send_transaction",
            "transaction",
            AuditStatus::Started,
            None,
        )
        .await;

        // The worker owns the send permit even if the HTTP session goes away. Shutdown
        // cancels consent waits, but a send that has started locking inputs must finish.
        let handler = self.clone();
        tokio::spawn(async move {
            let result = transaction::send_transaction(
                params.destination,
                params.amount,
                params.payment_id,
                handler.request_cancel.clone(),
            )
            .await;

            // Record the outcome even if the client disconnected while the send ran.
            let (status, details) = classify_transaction_audit_status(&result);
            handler
                .audit_tool_call_with_details(
                    "send_transaction",
                    "transaction",
                    status,
                    Some(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)),
                    details,
                )
                .await;
            result
        })
        .await
        .map_err(|err| err.to_string())?
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configs::config_mcp::ConfigMcpContent;
    use crate::configs::config_wallet::ConfigWallet;
    use crate::pin::PinLockerState;

    fn test_handler() -> TariMcpHandler {
        let (_tx, rx) = watch::channel(BaseNodeStatus::default());
        TariMcpHandler::new(Arc::new(rx), CancellationToken::new())
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn disabled_tiers_record_denied_audit_entries() {
        let temp = tempfile::tempdir().expect("tempdir");
        let saved_audit = AuditLog::swap_for_test(temp.path().join("mcp_audit.jsonl")).await;

        let prev = ConfigMcp::content().await;
        let mut disabled = ConfigMcpContent::default();
        disabled.set_read_tier_enabled(false);
        disabled.set_control_tier_enabled(false);
        disabled.set_transactions_enabled(false);
        *ConfigMcp::current().write().await._get_content_mut() = disabled;

        let handler = test_handler();
        assert!(handler.get_chain_status().await.is_err());
        assert!(handler.get_mining_status().await.is_err());
        assert!(
            handler
                .send_transaction(Parameters(SendTransactionParams {
                    destination: "addr".to_string(),
                    amount: "1".to_string(),
                    payment_id: None,
                }))
                .await
                .is_err()
        );

        *ConfigMcp::current().write().await._get_content_mut() = prev;
        let recent = AuditLog::get_recent(3).await;
        AuditLog::restore_for_test(saved_audit).await;

        assert_eq!(recent.len(), 3);
        assert!(
            recent
                .iter()
                .any(|e| e.tool_name == "get_chain_status" && e.status == AuditStatus::Denied),
            "disabled read-tier call must record AuditStatus::Denied: {recent:?}"
        );
        assert!(
            recent
                .iter()
                .any(|e| e.tool_name == "get_mining_status" && e.status == AuditStatus::Denied),
            "disabled control-tier call must record AuditStatus::Denied: {recent:?}"
        );
        assert!(
            recent
                .iter()
                .any(|e| e.tool_name == "send_transaction" && e.status == AuditStatus::Denied),
            "disabled transaction-tier call must record AuditStatus::Denied: {recent:?}"
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn send_transaction_without_pin_records_denied_audit_status() {
        let temp = tempfile::tempdir().expect("tempdir");
        let saved_audit = AuditLog::swap_for_test(temp.path().join("mcp_audit.jsonl")).await;

        let prev_mcp = ConfigMcp::content().await;
        let prev_wallet = ConfigWallet::content().await;

        let mut mcp_cfg = ConfigMcpContent::default();
        mcp_cfg.set_transactions_enabled(true);
        *ConfigMcp::current().write().await._get_content_mut() = mcp_cfg;

        let mut pin_state = PinLockerState::default();
        pin_state.set_pin_locked(false);
        let mut wallet_cfg = prev_wallet.clone();
        wallet_cfg.set_pin_locker_state(pin_state);
        *ConfigWallet::current().write().await._get_content_mut() = wallet_cfg;

        let handler = test_handler();
        let res = handler
            .send_transaction(Parameters(SendTransactionParams {
                destination: "addr".to_string(),
                amount: "1".to_string(),
                payment_id: None,
            }))
            .await;

        *ConfigMcp::current().write().await._get_content_mut() = prev_mcp;
        *ConfigWallet::current().write().await._get_content_mut() = prev_wallet;
        let latest = AuditLog::get_recent(1).await;
        AuditLog::restore_for_test(saved_audit).await;

        assert!(res.is_err());
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].tool_name, "send_transaction");
        assert_eq!(
            latest[0].status,
            AuditStatus::Denied,
            "refusal due to missing PIN must record AuditStatus::Denied"
        );
        assert_eq!(latest[0].details.as_deref(), Some("no_pin"));
    }

    #[test]
    fn classify_transaction_audit_status_maps_consent_and_policy_refusals_to_denied() {
        use transaction::TransactionError;

        assert_eq!(
            classify_transaction_audit_status(&Ok("{}".to_string())),
            (AuditStatus::Success, None)
        );
        assert_eq!(
            classify_transaction_audit_status(&Err(TransactionError::PinCancelled(
                "PIN entry cancelled".to_string()
            ))),
            (AuditStatus::Denied, Some("pin_cancelled".to_string()))
        );
        assert_eq!(
            classify_transaction_audit_status(&Err(TransactionError::Disabled("off".to_string()))),
            (AuditStatus::Denied, Some("disabled".to_string()))
        );
        assert_eq!(
            classify_transaction_audit_status(&Err(TransactionError::RateLimited(
                "slow down".to_string()
            ))),
            (AuditStatus::RateLimited, Some("rate_limited".to_string()))
        );
        assert_eq!(
            classify_transaction_audit_status(&Err(TransactionError::InvalidAddress(
                "bad".to_string()
            ))),
            (AuditStatus::Error, Some("invalid_address".to_string()))
        );
    }
}
