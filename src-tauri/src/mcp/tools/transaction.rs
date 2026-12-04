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

use std::str::FromStr;

use crate::LOG_TARGET_APP_LOGIC;
use crate::configs::config_mcp::ConfigMcp;
use crate::configs::trait_config::ConfigImpl;
use crate::events_emitter::EventsEmitter;
use crate::pin::PinManager;
use crate::wallet::send_gate::{GatedSendRequest, SendOrigin, gated_send_with_cancel};
use log::info;
use tari_transaction_components::tari_amount::{MicroMinotari, Minotari};

pub use crate::wallet::send_gate::TransactionError;

/// `McpTransactionDialog` and `EnterPinDialog` render `amount_micro_minotari / 1_000_000`
/// as an IEEE-754 JS `number`. Above `999_999_999_999_999` µT (`< 10^15`, matching
/// `send_gate::MAX_TAPPLET_AMOUNT`), that quotient can round to a neighbouring micro-unit
/// so the consent screen would differ from what is signed.
const MAX_MCP_TRANSACTION_AMOUNT: u64 = 999_999_999_999_999;

fn validate_amount(
    amount: &str,
    config: &crate::configs::config_mcp::ConfigMcpContent,
) -> Result<u64, String> {
    let trimmed = amount.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return Err("Invalid amount: expected a plain decimal XTM value".to_string());
    }

    let minotari_amount =
        Minotari::from_str(trimmed).map_err(|e| format!("Invalid amount: {e}"))?;
    let micro_minotari_amount = MicroMinotari::from(minotari_amount);
    let amount_u64 = micro_minotari_amount.as_u64();

    if amount_u64 == 0 {
        return Err("Amount must be greater than zero".to_string());
    }

    let effective_max = config
        .max_transaction_amount()
        .map_or(MAX_MCP_TRANSACTION_AMOUNT, |max| {
            max.min(MAX_MCP_TRANSACTION_AMOUNT)
        });
    if amount_u64 > effective_max {
        return Err(format!(
            "Amount {amount_u64} µT exceeds maximum allowed {effective_max} µT"
        ));
    }

    Ok(amount_u64)
}

fn should_emit_failure_result(error: &TransactionError, another_spend_holds_gate: bool) -> bool {
    match error {
        // Pre-dialog rejections never opened a confirmation modal; emitting a failure
        // result here would block on `FrontendReadyChannel`, spam desktop error toasts
        // on rate-limited/invalid MCP calls, and wipe any unrelated confirmation modal
        // currently stored in `useMcpStore`.
        TransactionError::Disabled(_)
        | TransactionError::NoPinConfigured(_)
        | TransactionError::InvalidAmount(_)
        | TransactionError::InvalidAddress(_)
        | TransactionError::RateLimited(_) => false,
        // When MCP is cancelled while queued behind another spend's gate permit, that
        // other spend owns the active confirmation dialog.
        TransactionError::Denied(_) if another_spend_holds_gate => false,
        TransactionError::Denied(_)
        | TransactionError::Timeout(_)
        | TransactionError::WalletError(_)
        | TransactionError::InternalError(_)
        | TransactionError::PinCancelled(_)
        | TransactionError::ChangeNotAffordable(_)
        | TransactionError::AbandonRefused { .. } => true,
    }
}

#[derive(serde::Serialize)]
struct SendTransactionSuccess {
    status: &'static str,
    destination: String,
    amount: String,
    amount_micro_minotari: u64,
    /// False when the node hasn't accepted the send yet: it is recorded and
    /// rebroadcast automatically, so it must not be sent again.
    accepted_by_node: bool,
    /// To follow the send in the transaction history, especially one not accepted yet.
    tx_id: String,
}

pub async fn send_transaction(
    destination: String,
    amount: String,
    payment_id: Option<String>,
    request_cancel: tokio_util::sync::CancellationToken,
) -> Result<String, TransactionError> {
    // MCP-specific policy. The user-consent gates (confirmation dialog, rate limiter and
    // the PIN prompt raised while signing) live in `wallet::send_gate::gated_send`, which
    // the in-app send command goes through as well.

    // 1. Check transactions enabled
    let config = ConfigMcp::content().await;
    if !*config.transactions_enabled() {
        return Err(TransactionError::Disabled(
            "Transaction tier is disabled. Enable transactions in MCP settings.".to_string(),
        ));
    }

    // 2. Check PIN is configured. MCP refuses outright without one; a dialog alone is not
    //    enough of a gate for a remote caller.
    if !PinManager::pin_locked().await {
        return Err(TransactionError::NoPinConfigured(
            "No PIN configured. Set up a PIN before enabling MCP transactions.".to_string(),
        ));
    }

    // 3. Parse and validate amount against the MCP per-transaction maximum
    let amount = amount.trim().to_string();
    let amount_u64 = validate_amount(&amount, &config).map_err(TransactionError::InvalidAmount)?;

    // 4. Validate destination address and payment ID before minting a request ID or
    //    entering the send gate so malformed MCP calls never emit UI transaction events.
    let destination = destination.trim().to_string();
    crate::wallet::send_gate::resolve_effective_payment_id(&destination, payment_id.as_deref())?;

    let amount_display = format!("{amount} XTM");
    let request_id = SendOrigin::Mcp.new_request_id();

    // No amount or destination in app logs: log bundles are included in support feedback archives.
    info!(target: LOG_TARGET_APP_LOGIC, "MCP: send_transaction requested (request_id={request_id})");

    // 5. Rate limit, confirmation dialog, PIN and the actual send
    let result = gated_send_with_cancel(
        GatedSendRequest {
            origin: SendOrigin::Mcp,
            request_id: request_id.clone(),
            amount,
            destination: destination.clone(),
            payment_id,
        },
        Some(request_cancel),
    )
    .await;

    match result {
        Ok(receipt) => {
            EventsEmitter::emit_mcp_transaction_result(
                crate::events::McpTransactionResultPayload {
                    request_id,
                    success: true,
                    error: None,
                },
            )
            .await;

            let result = SendTransactionSuccess {
                status: "success",
                destination,
                amount: amount_display,
                amount_micro_minotari: amount_u64,
                accepted_by_node: receipt.accepted_by_node,
                tx_id: receipt.tx_id,
            };
            serde_json::to_string(&result)
                .map_err(|e| TransactionError::InternalError(e.to_string()))
        }
        Err(e) => {
            let another_spend_holds_gate =
                crate::wallet::send_gate::try_exclusive_permit().is_err();
            if should_emit_failure_result(&e, another_spend_holds_gate) {
                EventsEmitter::emit_mcp_transaction_result(
                    crate::events::McpTransactionResultPayload {
                        request_id,
                        success: false,
                        error: Some(e.to_string()),
                    },
                )
                .await;
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::configs::config_mcp::ConfigMcpContent;

    // =========================================================================
    // validate_amount
    // =========================================================================

    #[test]
    fn validate_amount_valid_integer() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("1", &config);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), 1_000_000);
    }

    #[test]
    fn validate_amount_valid_decimal() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("1.5", &config);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), 1_500_000);
    }

    #[test]
    fn validate_amount_invalid_string() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("not_a_number", &config);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Invalid amount"));
    }

    #[test]
    fn validate_amount_empty_string() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("", &config);
        assert!(result.is_err());
    }

    #[test]
    fn validate_amount_exceeds_max() {
        let mut config = ConfigMcpContent::default();
        config.set_max_transaction_amount(Some(500_000)); // 0.5 XTM max
        let result = validate_amount("1", &config); // 1 XTM = 1_000_000 µT
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("exceeds maximum"));
    }

    #[test]
    fn validate_amount_at_max_boundary() {
        let mut config = ConfigMcpContent::default();
        config.set_max_transaction_amount(Some(1_000_000)); // 1 XTM max
        let result = validate_amount("1", &config); // exactly 1 XTM
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), 1_000_000);
    }

    #[test]
    fn validate_amount_no_max_configured() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("999999", &config);
        assert!(result.is_ok());
    }

    #[test]
    fn validate_amount_zero() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("0", &config);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("greater than zero"));
    }

    #[test]
    fn validate_amount_negative() {
        let config = ConfigMcpContent::default();
        let result = validate_amount("-1", &config);
        assert!(result.is_err());
    }

    #[test]
    fn validate_amount_rejects_amounts_above_js_exact_quotient_bound() {
        let default_config = ConfigMcpContent::default();
        assert_eq!(
            validate_amount("999999999.999999", &default_config)
                .expect("999,999,999.999999 XTM stays within exact JS quotient bound"),
            999_999_999_999_999
        );
        assert!(
            validate_amount("1000000000", &default_config).is_err(),
            "10^15 µT must be rejected even when max_transaction_amount is None"
        );
        assert!(
            validate_amount("9007199254.740993", &default_config).is_err(),
            "2^53 + 1 µT rounds in JS consent/PIN dialogs and must be rejected"
        );

        let mut high_cap_config = ConfigMcpContent::default();
        high_cap_config.set_max_transaction_amount(Some(u64::MAX));
        assert!(
            validate_amount("1000000000", &high_cap_config).is_err(),
            "configured max_transaction_amount above 999_999_999_999_999 µT must still cap at JS-safe bound"
        );
    }

    #[test]
    fn validate_amount_rejects_unit_suffixes_that_corrupt_display() {
        let config = ConfigMcpContent::default();
        for suffixed in ["500000 uT", "500000 µT", "500000 UT", "1.5 T", "7t"] {
            assert!(
                validate_amount(suffixed, &config).is_err(),
                "unit-suffixed input {suffixed:?} must be rejected so amount_display never becomes '{suffixed} XTM'"
            );
        }
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn pre_dialog_failures_return_immediately_without_emitting_ui_result() {
        use std::time::Duration;
        use tokio_util::sync::CancellationToken;

        use crate::configs::config_wallet::ConfigWallet;
        use crate::pin::PinLockerState;

        let prev_mcp = ConfigMcp::content().await;
        let prev_wallet = ConfigWallet::content().await;

        let mut mcp_cfg = prev_mcp.clone();
        mcp_cfg.set_transactions_enabled(true);
        *ConfigMcp::current().write().await._get_content_mut() = mcp_cfg;

        let mut pin_state = PinLockerState::default();
        pin_state.set_pin_locked(true);
        let mut wallet_cfg = prev_wallet.clone();
        wallet_cfg.set_pin_locker_state(pin_state);
        *ConfigWallet::current().write().await._get_content_mut() = wallet_cfg;

        let gate_holder = crate::wallet::send_gate::try_exclusive_permit()
            .expect("exclusive gate permit available");

        // 1. Invalid destination while another spend holds the gate: must fail upfront
        //    without blocking on the gate or calling EventsEmitter::emit_mcp_transaction_result.
        let bad_addr_res = tokio::time::timeout(
            Duration::from_millis(100),
            send_transaction(
                "not_a_valid_tari_address".to_string(),
                "1".to_string(),
                None,
                CancellationToken::new(),
            ),
        )
        .await;

        // 2. Cancelled MCP request while another spend holds the gate: must not emit
        //    McpTransactionResultPayload (which would hang before FrontendReady or clear
        //    the gate holder's active confirmation modal).
        let valid_esme_addr = "f25eNHz2YnBVKHaqNuacGyDFB321RwwCnTr4vb2SjQCgDZVXyNNthc7zftQKRDu6evLjvSUD8W5akpPMdhS4HQ9kF3g";
        let cancel = CancellationToken::new();
        cancel.cancel();
        let cancelled_res = tokio::time::timeout(
            Duration::from_millis(100),
            send_transaction(valid_esme_addr.to_string(), "1".to_string(), None, cancel),
        )
        .await;

        drop(gate_holder);
        *ConfigMcp::current().write().await._get_content_mut() = prev_mcp;
        *ConfigWallet::current().write().await._get_content_mut() = prev_wallet;

        let bad_addr_err = bad_addr_res
            .expect("invalid destination must not block on FrontendReadyChannel or gate")
            .expect_err("invalid destination must fail");
        assert!(matches!(bad_addr_err, TransactionError::InvalidAddress(_)));

        let cancelled_err = cancelled_res
            .expect("pre-gate cancellation must not emit McpTransactionResultPayload")
            .expect_err("cancelled send must fail");
        assert!(matches!(cancelled_err, TransactionError::Denied(_)));
    }

    #[test]
    fn failure_result_policy_suppresses_pre_dialog_errors_and_keeps_post_dialog_failures() {
        assert!(!should_emit_failure_result(
            &TransactionError::RateLimited("rate limited".to_string()),
            false
        ));
        assert!(!should_emit_failure_result(
            &TransactionError::InvalidAddress("bad address".to_string()),
            false
        ));
        assert!(!should_emit_failure_result(
            &TransactionError::Denied("MCP server stopped".to_string()),
            true
        ));
        assert!(should_emit_failure_result(
            &TransactionError::Denied("MCP server stopped".to_string()),
            false
        ));
        assert!(should_emit_failure_result(
            &TransactionError::PinCancelled("cancelled".to_string()),
            false
        ));
        assert!(should_emit_failure_result(
            &TransactionError::WalletError("broadcast failed".to_string()),
            false
        ));
    }
}
