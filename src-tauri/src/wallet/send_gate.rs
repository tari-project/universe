// Copyright 2025. The Tari Project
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

//! The single gated entry point for spending funds.
//!
//! Every caller that can move funds (the `send_one_sided_to_stealth_address` Tauri
//! command used by the in-app send flow and by the tapplet bridge, the MCP
//! `send_transaction` tool, the `burn_to_l2` command, the `l2_send` command, the
//! `l2_claim_burn` command and the `l2_shield` / `l2_unshield` commands) goes through the
//! same gates: [`gated_send`], [`gated_burn`], [`gated_l2_send`], [`gated_l2_claim`] and
//! [`gated_l2_convert`] share [`pass_gates`]. Two user-facing gates exist:
//!
//! * **PIN** — when a PIN is configured it is requested (and validated, with lockout on
//!   repeated failures) by [`crate::internal_wallet::InternalWallet::get_signing_wallet`],
//!   which [`crate::wallet::minotari_wallet::MinotariWalletManager::send_one_sided_transaction`]
//!   and [`crate::wallet::minotari_wallet::MinotariWalletManager::burn_to_l2`] call
//!   before they create (and so lock the inputs of) the transaction, and
//!   [`crate::ootle::OotleWalletManager::send_xtr`],
//!   [`crate::ootle::OotleWalletManager::convert_xtr`] and
//!   [`crate::ootle::OotleWalletManager::claim_burn`] ask for it before they build the L2
//!   transaction. That is the real
//!   gate: a script running in the webview does not know the PIN. The prompt carries a
//!   [`crate::events::PinPromptContext`] so the user can see the amount and the
//!   destination (or L2 claim key) they are approving.
//! * **Confirmation dialog** — a backend-driven approve/deny dialog emitted to the
//!   frontend. It is required whenever there is no PIN to fall back on (and always for
//!   MCP, which additionally refuses to run at all without a configured PIN). Burns
//!   also refuse to run without a PIN, so they never fall back to the dialog alone.

use std::fmt;
use std::str::FromStr;
use std::sync::LazyLock;
use std::time::Duration;

use log::{info, warn};
use minotari_wallet::transactions::{
    abandon::AbandonSendError, input_selector::UtxoSelectionError, one_sided_transaction::Recipient,
};
use serde::Serialize;
use tari_common::configuration::Network;
use tari_common_types::tari_address::{TariAddress, TariAddressFeatures};
use tari_ootle_wallet_sdk::{DestinationTag, OotleAddress, crypto::memo::Memo};
use tari_transaction_components::tari_amount::{MicroMinotari, Minotari};

use crate::LOG_TARGET_APP_LOGIC;
use crate::events::McpTransactionConfirmationPayload;
use crate::events::PinPromptContext;
use crate::events_emitter::EventsEmitter;
use crate::mcp::rate_limiter::TransactionRateLimiter;
use crate::ootle::{Conversion, L2TransferVisibility, OotleWalletManager};
use crate::pin::{PinCancelled, PinManager};
use crate::wallet::minotari_wallet::transaction::parse_destination_address;
use crate::wallet::minotari_wallet::{
    BurnReceipt, MinotariWalletManager, SendReceipt, StalledTransaction,
};

const DIALOG_TIMEOUT_SECS: u64 = 120;

#[derive(Debug)]
pub enum TransactionError {
    Disabled(String),
    NoPinConfigured(String),
    InvalidAmount(String),
    InvalidAddress(String),
    RateLimited(String),
    Denied(String),
    Timeout(String),
    WalletError(String),
    InternalError(String),
    /// The user closed the PIN prompt.
    PinCancelled(String),
    /// The funds cover the amount and fee, but not the change output every send keeps.
    ChangeNotAffordable(String),
    /// The wallet refused to abandon a send; `code` says why.
    AbandonRefused {
        code: &'static str,
        message: String,
    },
}

impl TransactionError {
    /// A stable code the frontend switches on. It comes from the error's type, never
    /// from its text, which can carry what a base node said.
    pub fn code(&self) -> &'static str {
        match self {
            TransactionError::Disabled(_) => "disabled",
            TransactionError::NoPinConfigured(_) => "no_pin",
            TransactionError::InvalidAmount(_) => "invalid_amount",
            TransactionError::InvalidAddress(_) => "invalid_address",
            TransactionError::RateLimited(_) => "rate_limited",
            TransactionError::Denied(_) => "denied",
            TransactionError::Timeout(_) => "timeout",
            TransactionError::WalletError(_) => "wallet_error",
            TransactionError::InternalError(_) => "internal_error",
            TransactionError::PinCancelled(_) => "pin_cancelled",
            TransactionError::ChangeNotAffordable(_) => "change_not_affordable",
            TransactionError::AbandonRefused { code, .. } => code,
        }
    }

    /// The error as a Tauri command returns it: `[code] message`. The code always
    /// leads, so text from a node inside the message cannot pass for one.
    pub fn to_command_error(&self) -> String {
        format!("[{}] {}", self.code(), self)
    }
}

/// A wallet failure, classified by the error types in its chain.
fn wallet_failure(context: &str, error: anyhow::Error) -> TransactionError {
    let message = format!("{context}: {error:#}");
    for cause in error.chain() {
        if cause.is::<PinCancelled>() {
            return TransactionError::PinCancelled(message);
        }
        if let Some(UtxoSelectionError::ChangeNotAffordable { .. }) = cause.downcast_ref() {
            return TransactionError::ChangeNotAffordable(message);
        }
        if let Some(refused) = cause.downcast_ref::<AbandonSendError>() {
            let code = match refused {
                // Not found / not stalled only happen if it changed since the pre-check.
                AbandonSendError::NotFound(_)
                | AbandonSendError::NotPending { .. }
                | AbandonSendError::NotStalled { .. } => "abandon_not_pending",
                AbandonSendError::InputSpent { .. } => "abandon_input_spent",
                AbandonSendError::ChangeInUse { .. } => "abandon_change_in_use",
                AbandonSendError::ChangeAlreadyMined { .. } => "abandon_change_already_mined",
                AbandonSendError::NoChangeOutput { .. } => "abandon_no_change_output",
                AbandonSendError::Db(_) => break,
            };
            return TransactionError::AbandonRefused { code, message };
        }
    }
    TransactionError::WalletError(message)
}

impl fmt::Display for TransactionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TransactionError::Disabled(msg)
            | TransactionError::NoPinConfigured(msg)
            | TransactionError::InvalidAmount(msg)
            | TransactionError::InvalidAddress(msg)
            | TransactionError::RateLimited(msg)
            | TransactionError::Denied(msg)
            | TransactionError::Timeout(msg)
            | TransactionError::WalletError(msg)
            | TransactionError::InternalError(msg)
            | TransactionError::PinCancelled(msg)
            | TransactionError::ChangeNotAffordable(msg)
            | TransactionError::AbandonRefused { message: msg, .. } => write!(f, "{}", msg),
        }
    }
}

/// Where a send request came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendOrigin {
    /// The in-app send UI, or anything else able to reach `invoke`.
    App,
    /// The MCP `send_transaction` tool.
    Mcp,
    /// The `send_one_sided_from_tapplet` and `l2_send_from_tapplet` Tauri commands, which
    /// only the tapplet signer calls.
    Tapplet,
}

impl SendOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            SendOrigin::App => "app",
            SendOrigin::Mcp => "mcp",
            SendOrigin::Tapplet => "tapplet",
        }
    }

    fn request_id_prefix(self) -> &'static str {
        match self {
            SendOrigin::App => "app_tx",
            SendOrigin::Mcp => "mcp_tx",
            SendOrigin::Tapplet => "tapplet_tx",
        }
    }

    /// Mint an id correlating the confirmation dialog with the result reported for it.
    pub fn new_request_id(self) -> String {
        format!("{}_{}", self.request_id_prefix(), uuid::Uuid::new_v4())
    }

    /// Whether an explicit approve/deny dialog must be shown before signing.
    ///
    /// MCP always confirms. The app confirms only when no PIN is configured, because
    /// with a PIN the signing step already prompts for it (and that prompt shows the
    /// same amount/destination details) — asking twice would just train users to click
    /// through.
    fn requires_confirmation(self, pin_configured: bool) -> bool {
        match self {
            SendOrigin::Mcp => true,
            SendOrigin::App | SendOrigin::Tapplet => !pin_configured,
        }
    }

    /// Whether a transaction rate limiter applies. MCP and tapplet sends each have their own,
    /// so one can't use up the other's quota.
    fn enforces_rate_limit(self) -> bool {
        matches!(self, SendOrigin::Mcp | SendOrigin::Tapplet)
    }
}

pub struct GatedSendRequest {
    pub origin: SendOrigin,
    /// Correlates the confirmation dialog with the result the caller reports for it;
    /// mint it with [`SendOrigin::new_request_id`].
    pub request_id: String,
    pub amount: String,
    pub destination: String,
    pub payment_id: Option<String>,
}

/// A burn of L1 funds, claimable on L2 by `claim_public_key`. Only the in-app UI can
/// ask for one, so the origin is always [`SendOrigin::App`].
pub struct GatedBurnRequest {
    pub request_id: String,
    pub amount: String,
    /// Hex-encoded L2 claim public key.
    pub claim_public_key: String,
    pub payment_id: Option<String>,
}

/// An XTR send from one of the wallet's own L2 accounts, asked for by the in-app UI
/// ([`SendOrigin::App`]) or the tapplet signer ([`SendOrigin::Tapplet`]).
pub struct GatedL2SendRequest {
    pub origin: SendOrigin,
    pub app_handle: tauri::AppHandle,
    pub request_id: String,
    pub amount: String,
    /// Ootle address to send to.
    pub destination: String,
    /// Component address of the L2 account paying.
    pub account: String,
    /// Pay reference for the recipient, UTF-8, at most 64 bytes.
    pub pay_ref: Option<String>,
    /// Whether the transfer output is private (stealth) or public (revealed).
    pub visibility: L2TransferVisibility,
}

/// A shield or unshield of one of the wallet's own L2 accounts. Only the in-app UI can ask
/// for one, so the origin is always [`SendOrigin::App`].
pub struct GatedL2ConvertRequest {
    pub app_handle: tauri::AppHandle,
    pub request_id: String,
    pub conversion: Conversion,
    pub amount: String,
    /// Component address of the L2 account whose funds move.
    pub account: String,
}

/// What is being spent, in the terms the user has to approve it in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpendKind {
    Send {
        destination: String,
    },
    Burn {
        claim_public_key: String,
    },
    L2Send {
        destination: String,
        account: String,
        /// The pay reference the output carries, as text.
        pay_ref: Option<String>,
        visibility: L2TransferVisibility,
    },
    L2Claim {
        commitment: String,
    },
    /// Moving the account's own funds between its revealed and confidential balances.
    L2Convert {
        conversion: Conversion,
        account: String,
        /// The account's own Ootle address, shown where a send shows the recipient.
        address: String,
    },
    /// Giving up stalled send or burn `tx_id`, which hands its inputs back.
    Abandon {
        tx_id: String,
        /// The user accepted that it has no change output to recognise it by.
        accept_unreconcilable: bool,
        is_burn: bool,
    },
}

impl SpendKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SpendKind::Send { .. } => "send",
            SpendKind::Burn { .. } => "burn",
            SpendKind::L2Send { .. } => "l2_send",
            SpendKind::L2Claim { .. } => "l2_claim",
            SpendKind::L2Convert {
                conversion: Conversion::Shield,
                ..
            } => "l2_shield",
            SpendKind::L2Convert {
                conversion: Conversion::Unshield,
                ..
            } => "l2_unshield",
            SpendKind::Abandon { .. } => "abandon",
        }
    }

    /// The counterparty shown to the user: the address for a send, the L2 claim key
    /// for a burn. A burn has no recipient, and the claim key is the only thing that
    /// can ever get the funds back, so that is what the user must be asked to check. A
    /// claim shows the commitment of the burn being claimed, a conversion the account's own
    /// address.
    pub fn counterparty(&self) -> &str {
        match self {
            SpendKind::Send { destination } | SpendKind::L2Send { destination, .. } => destination,
            SpendKind::Burn { claim_public_key } => claim_public_key,
            SpendKind::L2Claim { commitment } => commitment,
            SpendKind::L2Convert { address, .. } => address,
            SpendKind::Abandon { tx_id, .. } => tx_id,
        }
    }

    fn pin_context(
        &self,
        origin: SendOrigin,
        amount_micro_minotari: u64,
        payment_id: Option<String>,
        payment_id_overridden: bool,
    ) -> PinPromptContext {
        match self {
            SpendKind::Send { destination } => PinPromptContext::Send {
                amount_micro_minotari,
                destination: destination.clone(),
                payment_id,
                payment_id_overridden,
                origin: origin.as_str().to_string(),
                fee_micro_minotari: None,
            },
            SpendKind::Burn { claim_public_key } => PinPromptContext::Burn {
                amount_micro_minotari,
                claim_public_key: claim_public_key.clone(),
                payment_id,
            },
            SpendKind::L2Send {
                destination,
                account,
                pay_ref,
                visibility,
            } => PinPromptContext::L2Send {
                amount_micro_minotari,
                destination: destination.clone(),
                account: account.clone(),
                pay_ref: pay_ref.clone(),
                origin: origin.as_str().to_string(),
                visibility: *visibility,
                fee_micro_minotari: None,
            },
            SpendKind::L2Claim { commitment } => PinPromptContext::L2Claim {
                amount_micro_minotari,
                commitment: commitment.clone(),
                fee_micro_minotari: None,
            },
            SpendKind::L2Convert {
                conversion: Conversion::Shield,
                account,
                address,
            } => PinPromptContext::L2Shield {
                amount_micro_minotari,
                account: account.clone(),
                address: address.clone(),
                fee_micro_minotari: None,
            },
            SpendKind::L2Convert {
                conversion: Conversion::Unshield,
                account,
                address,
            } => PinPromptContext::L2Unshield {
                amount_micro_minotari,
                account: account.clone(),
                address: address.clone(),
                fee_micro_minotari: None,
            },
            SpendKind::Abandon {
                tx_id,
                accept_unreconcilable,
                is_burn,
            } => PinPromptContext::Abandon {
                amount_micro_minotari,
                tx_id: tx_id.clone(),
                accept_unreconcilable: *accept_unreconcilable,
                is_burn: *is_burn,
            },
        }
    }

    /// The currency the amount is in: TARI on L2, XTM on L1.
    fn currency(&self) -> &'static str {
        match self {
            SpendKind::L2Send { .. } | SpendKind::L2Claim { .. } | SpendKind::L2Convert { .. } => {
                "TARI"
            }
            SpendKind::Send { .. } | SpendKind::Burn { .. } | SpendKind::Abandon { .. } => "XTM",
        }
    }
}

/// Payment id an L1 send will actually carry, in the form the consent screens show.
///
/// Since minotari 0.3.0 an address with the payment-id feature replaces the caller's
/// Message: [`Recipient::payment_id_bytes`] sends the address's bytes as they are, text
/// or not. Printable ASCII is shown as text. Anything else is `0x` hex, so a binary exchange reference
/// is visible instead of the Message the caller typed.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct EffectivePaymentId {
    /// `None` when the output carries no payment id.
    pub payment_id: Option<String>,
    /// The address's embedded id is what will be sent, and it is not the Message the
    /// caller typed. An empty Message still differs from an embedded id.
    pub payment_id_overridden: bool,
}

/// Decode the payment id [`Recipient::payment_id_bytes`] will put on chain.
pub fn effective_payment_id(
    address: &TariAddress,
    typed_payment_id: Option<&str>,
) -> EffectivePaymentId {
    let typed = typed_payment_id.filter(|id| !id.is_empty());
    let recipient = Recipient {
        address: address.clone(),
        amount: MicroMinotari(0),
        payment_id: typed.map(str::to_string),
    };
    let bytes = recipient
        .payment_id_bytes()
        .filter(|bytes| !bytes.is_empty());
    let embedded = address.features().contains(TariAddressFeatures::PAYMENT_ID);
    EffectivePaymentId {
        // Bytes, not display strings: typing the hex of a binary id is not sending it.
        payment_id_overridden: embedded && bytes.as_deref() != typed.map(str::as_bytes),
        payment_id: bytes.as_deref().map(display_payment_id_bytes),
    }
}

/// Printable ASCII is shown as text, anything else as `0x` hex, so a consent screen can't
/// show a lookalike (bidi, zero-width, confusable) of the bytes that are sent.
fn display_payment_id_bytes(bytes: &[u8]) -> String {
    if bytes.iter().all(|b| b.is_ascii_graphic() || *b == b' ') {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        format!("0x{}", hex::encode(bytes))
    }
}

/// [`effective_payment_id`] for a destination string, parsed the same way the send is.
pub fn resolve_effective_payment_id(
    destination: &str,
    typed_payment_id: Option<&str>,
) -> Result<EffectivePaymentId, TransactionError> {
    let address = parse_destination_address(destination)
        .map_err(|e| TransactionError::InvalidAddress(e.to_string()))?;
    Ok(effective_payment_id(&address, typed_payment_id))
}

/// Payment id fields for the confirmation payload and the PIN prompt.
///
/// Only an L1 send can have an id embedded in the address. Burns and L2 spends show the
/// caller's own reference.
fn consent_payment_id(
    kind: &SpendKind,
    typed_payment_id: Option<&str>,
) -> Result<EffectivePaymentId, TransactionError> {
    match kind {
        SpendKind::Send { destination } => {
            resolve_effective_payment_id(destination, typed_payment_id)
        }
        _ => Ok(EffectivePaymentId {
            payment_id: typed_payment_id.map(str::to_string),
            payment_id_overridden: false,
        }),
    }
}

/// Proof that a spend has passed the gates. Holds the gate permit for as long as it
/// lives, so drop it only once the transaction has been signed and broadcast.
struct GatePass {
    _permit: tokio::sync::SemaphorePermit<'static>,
    pin_context: PinPromptContext,
}

static TXN_DIALOG_GATE: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(1));

/// The gate permit, for work that must not overlap any spend: a wallet reset deletes
/// the folder a burn records its claim proof in. Fails instead of waiting, so a reset
/// doesn't sit behind a dialog the user has open.
pub fn try_exclusive_permit() -> Result<tokio::sync::SemaphorePermit<'static>, anyhow::Error> {
    TXN_DIALOG_GATE.try_acquire().map_err(|_| {
        anyhow::anyhow!("A transaction is in progress. Try again once it has finished.")
    })
}

static INFLIGHT: LazyLock<tokio::sync::Mutex<Option<InFlightTxn>>> =
    LazyLock::new(|| tokio::sync::Mutex::new(None));

static TXN_RATE_LIMITER: LazyLock<tokio::sync::Mutex<TransactionRateLimiter>> =
    LazyLock::new(|| tokio::sync::Mutex::new(TransactionRateLimiter::new()));
/// Tapplet sends, counted separately from MCP and not tied to the MCP config's limit.
static TAPPLET_RATE_LIMITER: LazyLock<tokio::sync::Mutex<TransactionRateLimiter>> =
    LazyLock::new(|| tokio::sync::Mutex::new(TransactionRateLimiter::new()));
const TAPPLET_SENDS_PER_MINUTE: u32 = 5;

struct InFlightTxn {
    origin: SendOrigin,
    request_id: String,
    tx: tokio::sync::oneshot::Sender<TxnDialogResponse>,
}

pub struct TxnDialogResponse {
    pub approved: bool,
}

/// Parse an XTM amount string into µT, rejecting unparseable and zero amounts.
pub fn parse_amount(amount: &str) -> Result<u64, TransactionError> {
    let minotari_amount = Minotari::from_str(amount)
        .map_err(|e| TransactionError::InvalidAmount(format!("Invalid amount: {e}")))?;
    let amount_u64 = MicroMinotari::from(minotari_amount).as_u64();

    if amount_u64 == 0 {
        return Err(TransactionError::InvalidAmount(
            "Amount must be greater than zero".to_string(),
        ));
    }

    Ok(amount_u64)
}

/// `amount` µT as the decimal string a user would type for it.
fn micro_to_decimal(amount: u64) -> String {
    format!("{}.{:06}", amount / 1_000_000, amount % 1_000_000)
}

/// Send funds behind the user-consent gates described in the module docs.
///
/// Returns as soon as the transaction has been signed, recorded and broadcast, saying
/// whether the node accepted it; emitting result events / balance refreshes is left to
/// the caller.
pub async fn gated_send(request: GatedSendRequest) -> Result<SendReceipt, TransactionError> {
    gated_send_with_cancel(request, None).await
}

pub async fn gated_send_with_cancel(
    request: GatedSendRequest,
    request_cancel: Option<tokio_util::sync::CancellationToken>,
) -> Result<SendReceipt, TransactionError> {
    let GatedSendRequest {
        origin,
        request_id,
        amount,
        destination,
        payment_id,
    } = request;

    let amount_u64 = parse_amount(&amount)?;
    let kind = SpendKind::Send { destination };
    let gates = pass_gates(origin, request_id, &amount, amount_u64, &kind, &payment_id);
    let pass = if let Some(cancel) = &request_cancel {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(TransactionError::Denied("MCP server stopped".to_string())),
            result = gates => result?,
        }
    } else {
        gates.await?
    };

    // The PIN dialog (when a PIN is configured) is raised from here on, before the
    // minotari transaction is created, and carries the amount/destination.
    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: executing send (origin={})",
        origin.as_str()
    );
    let SpendKind::Send { destination } = kind else {
        unreachable!("gated_send builds a Send kind")
    };
    MinotariWalletManager::send_one_sided_transaction(
        destination,
        amount_u64,
        payment_id,
        Some(pass.pin_context),
        request_cancel,
    )
    .await
    .map_err(|e| wallet_failure("Transaction failed", e))
}

/// Networks with an L2 Universe can use. A burn anywhere else would just destroy funds.
/// MainNet additionally needs one of the L2 access flags, see [`check_l2_allowed`].
pub fn network_supports_l2(network: Network) -> bool {
    matches!(
        network,
        Network::Esmeralda | Network::MainNet | Network::LocalNet
    )
}

/// Either flag opens L2 on MainNet, the same pair `useHasL2Access` checks: the wallet
/// flag for the pre-launch panel (pre-burns), the live flag once Ootle has launched.
pub const L2_ACCESS_FLAGS: [&str; 2] = ["ootle-wallet-available", "ootle-mainnet-live"];

/// How long a fetched answer about the MainNet L2 flags is reused, on or off.
const L2_FLAG_CACHE_TTL: Duration = Duration::from_secs(60);
/// How long the flag request may take before L2 is refused.
const L2_FLAG_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// The last answer from the feature service. Only answers are kept, never errors.
#[derive(Default)]
struct L2FlagCache {
    entry: Option<(std::time::Instant, bool)>,
}

impl L2FlagCache {
    /// The cached answer while it is fresh, else whatever `fetch` returns. An error is
    /// returned as is and leaves the cache empty, so the next check asks again.
    async fn get_or_fetch<F, Fut>(
        &mut self,
        now: std::time::Instant,
        fetch: F,
    ) -> Result<bool, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<bool, String>>,
    {
        if let Some((at, on)) = self.entry
            && now.saturating_duration_since(at) < L2_FLAG_CACHE_TTL
        {
            return Ok(on);
        }
        self.entry = None;
        let on = fetch().await?;
        self.entry = Some((now, on));
        Ok(on)
    }
}

/// Held across the fetch so concurrent checks share one request.
static L2_FLAG_CACHE: LazyLock<tokio::sync::Mutex<L2FlagCache>> =
    LazyLock::new(|| tokio::sync::Mutex::new(L2FlagCache::default()));

/// Whether the enabled features include one of [`L2_ACCESS_FLAGS`]. Exact names only,
/// as the frontend compares them.
fn l2_access_flag_on(features: &[String]) -> bool {
    features
        .iter()
        .any(|f| L2_ACCESS_FLAGS.contains(&f.as_str()))
}

/// Whether the feature service has one of [`L2_ACCESS_FLAGS`] on, read by the backend
/// itself and never taken from the frontend. Cached for [`L2_FLAG_CACHE_TTL`].
async fn mainnet_l2_flag_on() -> Result<bool, String> {
    L2_FLAG_CACHE
        .lock()
        .await
        .get_or_fetch(std::time::Instant::now(), || async {
            crate::airdrop::fetch_enabled_features(L2_FLAG_FETCH_TIMEOUT)
                .await
                .map(|features| l2_access_flag_on(&features))
                .map_err(|e| format!("{e:#}"))
        })
        .await
}

/// Checks run before anything on L2 (and any burn to it) shows a dialog or takes the
/// gate permit. L2 needs a PIN: without one the only gate would be a confirmation
/// dialog, and a script in the webview can answer that. For the same reason MainNet's
/// L2 access flags are fetched here by the backend, not trusted from the frontend: on
/// MainNet one of [`L2_ACCESS_FLAGS`] must be on, and a failed lookup refuses L2.
pub async fn check_l2_allowed(
    network: Network,
    pin_configured: bool,
) -> Result<(), TransactionError> {
    check_l2_allowed_with(network, pin_configured, mainnet_l2_flag_on).await
}

/// [`check_l2_allowed`] with the MainNet flag lookup passed in. `mainnet_flag` is only
/// called on MainNet.
async fn check_l2_allowed_with<F, Fut>(
    network: Network,
    pin_configured: bool,
    mainnet_flag: F,
) -> Result<(), TransactionError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<bool, String>>,
{
    if !network_supports_l2(network) {
        return Err(TransactionError::Disabled(format!(
            "Layer 2 is not available on {network}"
        )));
    }
    if network == Network::MainNet {
        match mainnet_flag().await {
            Ok(true) => {}
            Ok(false) => {
                return Err(TransactionError::Disabled(
                    "Layer 2 is not available on mainnet yet".to_string(),
                ));
            }
            Err(e) => {
                warn!(
                    target: LOG_TARGET_APP_LOGIC,
                    "send gate: could not read the L2 access flags, refusing L2: {e}"
                );
                return Err(TransactionError::Disabled(
                    "Layer 2 is not available on mainnet: could not confirm it is enabled. Try again later."
                        .to_string(),
                ));
            }
        }
    }
    if !pin_configured {
        return Err(TransactionError::NoPinConfigured(
            "No PIN configured. Set up a PIN before using Layer 2.".to_string(),
        ));
    }
    Ok(())
}

/// Burn funds for L2 behind the same gates as [`gated_send`]. A burn cannot be undone,
/// so it is never allowed to skip a gate a send would have to pass.
pub async fn gated_burn(request: GatedBurnRequest) -> Result<BurnReceipt, TransactionError> {
    let GatedBurnRequest {
        request_id,
        amount,
        claim_public_key,
        payment_id,
    } = request;

    check_l2_allowed(
        Network::get_current_or_user_setting_or_default(),
        PinManager::pin_locked().await,
    )
    .await?;
    let amount_u64 = parse_amount(&amount)?;
    let kind = SpendKind::Burn { claim_public_key };
    let pass = pass_gates(
        SendOrigin::App,
        request_id,
        &amount,
        amount_u64,
        &kind,
        &payment_id,
    )
    .await?;

    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: executing burn"
    );
    let SpendKind::Burn { claim_public_key } = kind else {
        unreachable!("gated_burn builds a Burn kind")
    };
    MinotariWalletManager::burn_to_l2(
        claim_public_key,
        amount_u64,
        payment_id,
        Some(pass.pin_context),
    )
    .await
    .map_err(|e| wallet_failure("Burn failed", e))
}

/// Abandon a stalled send or burn behind the same gates as [`gated_send`]: it hands
/// the inputs back, and if the original still lands, a later spend of them fails.
pub async fn gated_abandon(
    request_id: String,
    tx_id: String,
    accept_unreconcilable: bool,
) -> Result<(), TransactionError> {
    // Burns have no history entry until mined, so the amount comes from the stalled list.
    let stalled = MinotariWalletManager::stalled_transactions()
        .await
        .map_err(|e| wallet_failure("Abandon failed", e))?;
    let Some(entry) = stalled.iter().find(|s| s.tx_id == tx_id) else {
        // Mined, rejected or already abandoned since the UI last looked: say that, not "try later".
        return Err(TransactionError::AbandonRefused {
            code: "abandon_not_pending",
            message: format!("Transaction {tx_id} is not stalled"),
        });
    };
    check_abandon(entry, accept_unreconcilable)?;
    let amount_u64 = entry.amount;
    let is_burn = entry.burn_commitment.is_some();
    let amount = micro_to_decimal(amount_u64);
    let kind = SpendKind::Abandon {
        tx_id,
        accept_unreconcilable,
        is_burn,
    };
    let pass = pass_gates(
        SendOrigin::App,
        request_id,
        &amount,
        amount_u64,
        &kind,
        &None,
    )
    .await?;

    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: executing abandon (tx_id={})",
        kind.counterparty()
    );
    let SpendKind::Abandon { tx_id, .. } = kind else {
        unreachable!("gated_abandon builds an Abandon kind")
    };
    MinotariWalletManager::abandon_stalled_transaction(
        &tx_id,
        accept_unreconcilable,
        Some(pass.pin_context),
    )
    .await
    .map_err(|e| wallet_failure("Abandon failed", e))
}

/// A burn is never abandoned without a change output: once it landed, the scan couldn't
/// tell that from its inputs going elsewhere, and the wallet would drop its only proof.
fn check_abandon(
    entry: &StalledTransaction,
    accept_unreconcilable: bool,
) -> Result<(), TransactionError> {
    if accept_unreconcilable && entry.burn_commitment.is_some() {
        return Err(TransactionError::AbandonRefused {
            code: "abandon_burn_unreconcilable",
            message: format!(
                "Burn {} has no change output, so it can't be abandoned safely",
                entry.tx_id
            ),
        });
    }
    Ok(())
}

/// Send XTR on L2 behind the same gates as [`gated_send`]. Refused without a PIN or off
/// Esmeralda, and the amount and destination address are checked before any dialog or
/// permit. Returns the L2 transaction id.
pub async fn gated_l2_send(request: GatedL2SendRequest) -> Result<String, TransactionError> {
    let GatedL2SendRequest {
        origin,
        app_handle,
        request_id,
        amount,
        destination,
        account,
        pay_ref,
        visibility,
    } = request;

    check_l2_allowed(
        Network::get_current_or_user_setting_or_default(),
        PinManager::pin_locked().await,
    )
    .await?;
    let amount_u64 = parse_amount(&amount)?;
    if origin == SendOrigin::Tapplet && visibility == L2TransferVisibility::Private {
        check_tapplet_pay_ref(pay_ref.as_deref())?;
    }
    let address = OotleWalletManager::parse_address(&destination)?;
    let (pay_ref, memo) = l2_send_memo(pay_ref.as_deref(), &address, visibility)?.unzip();
    // The parsed form, so the PIN prompt never shows padding the parser trimmed away.
    let kind = SpendKind::L2Send {
        destination: address.to_string(),
        account,
        pay_ref,
        visibility,
    };
    let pass = pass_gates(origin, request_id, &amount, amount_u64, &kind, &None).await?;

    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: executing L2 send (origin={})",
        origin.as_str()
    );
    let SpendKind::L2Send { account, .. } = kind else {
        unreachable!("gated_l2_send builds an L2Send kind")
    };
    OotleWalletManager::send_xtr(
        &app_handle,
        &account,
        address,
        amount_u64,
        visibility,
        memo,
        pass.pin_context,
    )
    .await
}

/// The pay reference an L2 send carries, as text for the PIN prompt, and the output memo
/// holding it. An explicit `pay_ref` must match the one embedded in the destination
/// address, if there is one; without an explicit one the embedded one is used.
/// Public transfers have no memo, so refuse a reference before asking for consent.
fn l2_send_memo(
    pay_ref: Option<&str>,
    destination: &OotleAddress,
    visibility: L2TransferVisibility,
) -> Result<Option<(String, Memo)>, TransactionError> {
    let embedded = destination.destination_tag().map(|tag| tag.as_bytes());
    if visibility == L2TransferVisibility::Public {
        if pay_ref.is_some() || embedded.is_some() {
            return Err(TransactionError::InvalidAddress(
                "Public L2 sends cannot carry a pay reference; remove it or send privately"
                    .to_string(),
            ));
        }
        return Ok(None);
    }
    let bytes = match (pay_ref.map(str::as_bytes), embedded) {
        (Some(explicit), Some(embedded)) if explicit != embedded => {
            return Err(TransactionError::InvalidAddress(
                "Pay reference differs from the one in the destination address".to_string(),
            ));
        }
        (Some(bytes), _) | (None, Some(bytes)) => bytes,
        (None, None) => return Ok(None),
    };
    let memo = DestinationTag::new_checked(bytes)
        .and_then(|_| Memo::new_destination_tag_and_message(bytes, ""))
        .ok_or_else(|| {
            TransactionError::InvalidAddress(format!(
                "Pay reference must be 1 to {} bytes",
                DestinationTag::MAX_LEN
            ))
        })?;
    Ok(Some((display_payment_id_bytes(bytes), memo)))
}

/// The PIN prompt shows the amount as a JS number divided by 10^6. Above 2^52 micro units that
/// quotient can round to a neighbouring micro unit, so what it shows could differ from what is
/// signed. Below 10^15 the quotient is under 2^30 and always rounds back exactly. Only a
/// tapplet chooses amounts that large unseen.
const MAX_TAPPLET_AMOUNT: u64 = 999_999_999_999_999;

fn check_tapplet_amount(amount_u64: u64) -> Result<(), TransactionError> {
    if amount_u64 > MAX_TAPPLET_AMOUNT {
        return Err(TransactionError::InvalidAmount(format!(
            "Amount must be at most {MAX_TAPPLET_AMOUNT} micro units"
        )));
    }
    Ok(())
}

/// A private tapplet send's pay ref is a bridge order id: a hyphenated UUID v4.
/// The signer checks this too, but it runs in the webview.
fn check_tapplet_pay_ref(pay_ref: Option<&str>) -> Result<(), TransactionError> {
    let is_uuid_v4 = pay_ref.is_some_and(|p| {
        p.len() == 36
            && uuid::Uuid::try_parse(p).is_ok_and(|u| {
                u.get_version_num() == 4 && u.get_variant() == uuid::Variant::RFC4122
            })
    });
    if !is_uuid_v4 {
        return Err(TransactionError::InvalidAddress(
            "Pay reference must be a UUID v4".to_string(),
        ));
    }
    Ok(())
}

/// Claim an L1 burn on L2 behind the same gates as [`gated_l2_send`]. Refused without a
/// PIN or on unsupported networks, and only for a burn whose proof file is there to claim. Returns
/// the L2 transaction id.
pub async fn gated_l2_claim(
    app_handle: tauri::AppHandle,
    request_id: String,
    commitment: String,
) -> Result<String, TransactionError> {
    check_l2_allowed(
        Network::get_current_or_user_setting_or_default(),
        PinManager::pin_locked().await,
    )
    .await?;
    let (file_name, proof) = OotleWalletManager::find_claimable_burn(&commitment)?;
    let amount_u64 = proof.claim_proof.value;
    let amount = micro_to_decimal(amount_u64);
    let kind = SpendKind::L2Claim { commitment };
    let pass = pass_gates(
        SendOrigin::App,
        request_id,
        &amount,
        amount_u64,
        &kind,
        &None,
    )
    .await?;

    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: executing L2 claim"
    );
    OotleWalletManager::claim_burn(&app_handle, file_name, proof, pass.pin_context).await
}

/// Shield or unshield an account's own XTR behind the same gates as [`gated_l2_send`].
/// Refused without a PIN or on unsupported networks, and the amount and account are checked
/// before any dialog or permit. Returns the L2 transaction id.
pub async fn gated_l2_convert(request: GatedL2ConvertRequest) -> Result<String, TransactionError> {
    let GatedL2ConvertRequest {
        app_handle,
        request_id,
        conversion,
        amount,
        account,
    } = request;

    check_l2_allowed(
        Network::get_current_or_user_setting_or_default(),
        PinManager::pin_locked().await,
    )
    .await?;
    let amount_u64 = parse_amount(&amount)?;
    let address = OotleWalletManager::account_address(&account).await?;
    let kind = SpendKind::L2Convert {
        conversion,
        account,
        address,
    };
    let pass = pass_gates(
        SendOrigin::App,
        request_id,
        &amount,
        amount_u64,
        &kind,
        &None,
    )
    .await?;

    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: executing L2 {}",
        conversion.as_str()
    );
    let SpendKind::L2Convert { account, .. } = kind else {
        unreachable!("gated_l2_convert builds an L2Convert kind")
    };
    OotleWalletManager::convert_xtr(
        &app_handle,
        &account,
        conversion,
        amount_u64,
        pass.pin_context,
    )
    .await
}

/// The most of `account`'s funds a `conversion` can move after its fee, in micro XTR, for
/// the Max button. Nothing is signed or submitted, but the fee dry run locks inputs while it
/// builds, so it takes the gate permit and fails at once instead of queueing behind a spend
/// the user has open.
pub async fn max_l2_conversion(
    account: String,
    conversion: Conversion,
) -> Result<u64, TransactionError> {
    check_l2_allowed(
        Network::get_current_or_user_setting_or_default(),
        PinManager::pin_locked().await,
    )
    .await?;
    let _permit =
        try_exclusive_permit().map_err(|e| TransactionError::WalletError(e.to_string()))?;
    OotleWalletManager::max_conversion(&account, conversion).await
}

/// Run the consent gates for one spend: serialise on the gate permit, then show the
/// approve/deny dialog when the origin requires it. On success the returned
/// [`GatePass`] carries the permit and the PIN context to sign under.
#[allow(clippy::too_many_lines)]
async fn pass_gates(
    origin: SendOrigin,
    request_id: String,
    amount: &str,
    amount_u64: u64,
    kind: &SpendKind,
    payment_id: &Option<String>,
) -> Result<GatePass, TransactionError> {
    if origin == SendOrigin::Tapplet {
        check_tapplet_amount(amount_u64)?;
    }
    // Before any dialog: a bad address fails here, and the screens below show the id
    // that will go on chain rather than the Message the caller typed.
    let consent = consent_payment_id(kind, payment_id.as_deref())?;
    let pin_configured = PinManager::pin_locked().await;
    let needs_confirmation = origin.requires_confirmation(pin_configured);
    let destination = kind.counterparty();

    // No amount or counterparty in these lines: app logs go out in feedback bundles.
    info!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: kind={} origin={} pin_configured={pin_configured} confirmation_dialog={needs_confirmation}",
        kind.as_str(),
        origin.as_str()
    );

    // One send at a time, held until the transaction has been signed and broadcast. This
    // does two jobs: concurrent requests can't race over INFLIGHT, and, when a PIN is
    // configured, the PIN prompt raised while signing is guaranteed to belong to exactly
    // one send. The prompt is answered through a single `pin-dialog-response` event that
    // is delivered to every listener registered at that moment, so without this permit a
    // burst of sends would all be signed by the one PIN entry the user typed for the
    // transaction they could see.
    let permit = TXN_DIALOG_GATE
        .acquire()
        .await
        .map_err(|_| TransactionError::InternalError("Transaction gate closed".to_string()))?;

    // Rate limit check (after acquiring gate to avoid burning quota). Tapplet sends behind a
    // PIN skip the confirmation dialog, so this sits outside it.
    if origin.enforces_rate_limit() {
        let allowed = match origin {
            SendOrigin::Tapplet => TAPPLET_RATE_LIMITER
                .lock()
                .await
                .check_allowed(TAPPLET_SENDS_PER_MINUTE),
            _ => {
                TXN_RATE_LIMITER
                    .lock()
                    .await
                    .check_transaction_allowed()
                    .await
            }
        };
        if !allowed {
            return Err(TransactionError::RateLimited(
                "Transaction rate limit exceeded. Try again later.".to_string(),
            ));
        }
    }

    if needs_confirmation {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        let _cleanup_guard = {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin,
                request_id: request_id.clone(),
                tx,
            });
            InFlightCleanupGuard {
                request_id: request_id.clone(),
            }
        };

        let amount_display = format!("{amount} {}", kind.currency());
        info!(
            target: LOG_TARGET_APP_LOGIC,
            "send gate: confirmation dialog emitted (request_id={request_id}, origin={})",
            origin.as_str()
        );

        let fee_micro_minotari = if matches!(kind, SpendKind::Send { .. }) {
            // The typed Message: the estimator resolves the bytes the output carries itself.
            Some(
                MinotariWalletManager::estimate_one_sided_fee(
                    destination,
                    amount_u64,
                    payment_id.clone(),
                )
                .await
                .map_err(|err| TransactionError::InternalError(err.to_string()))?,
            )
        } else {
            None
        };

        EventsEmitter::emit_mcp_transaction_confirmation(McpTransactionConfirmationPayload {
            request_id: request_id.clone(),
            kind: kind.as_str().to_string(),
            destination: destination.to_string(),
            amount_micro_minotari: amount_u64,
            amount_display,
            origin: origin.as_str().to_string(),
            payment_id: consent.payment_id.clone(),
            payment_id_overridden: consent.payment_id_overridden,

            accept_unreconcilable: matches!(
                kind,
                SpendKind::Abandon {
                    accept_unreconcilable: true,
                    ..
                }
            ),
            is_burn: matches!(kind, SpendKind::Abandon { is_burn: true, .. }),

            fee_micro_minotari,
            l2_visibility: match kind {
                SpendKind::L2Send { visibility, .. } => Some(*visibility),
                _ => None,
            },
        })
        .await;

        await_confirmation(rx).await?;
        info!(target: LOG_TARGET_APP_LOGIC, "send gate: transaction approved by user (origin={})", origin.as_str());
    }

    Ok(GatePass {
        _permit: permit,
        pin_context: kind.pin_context(
            origin,
            amount_u64,
            consent.payment_id,
            consent.payment_id_overridden,
        ),
    })
}

struct InFlightCleanupGuard {
    request_id: String,
}

impl Drop for InFlightCleanupGuard {
    fn drop(&mut self) {
        let request_id = std::mem::take(&mut self.request_id);
        if let Ok(mut guard) = INFLIGHT.try_lock() {
            if guard
                .as_ref()
                .is_some_and(|txn| txn.request_id == request_id)
                && let Some(txn) = guard.take()
            {
                deny_and_log(txn);
            }
        } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let mut guard = INFLIGHT.lock().await;
                if guard
                    .as_ref()
                    .is_some_and(|txn| txn.request_id == request_id)
                    && let Some(txn) = guard.take()
                {
                    deny_and_log(txn);
                }
            });
        } else {
            warn!(target: LOG_TARGET_APP_LOGIC, "send gate: in-flight transaction left uncleared, lock busy and no runtime");
        }
    }
}

async fn await_confirmation(
    rx: tokio::sync::oneshot::Receiver<TxnDialogResponse>,
) -> Result<(), TransactionError> {
    let response = match tokio::time::timeout(Duration::from_secs(DIALOG_TIMEOUT_SECS), rx).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => {
            clear_inflight().await;
            return Err(TransactionError::InternalError(
                "Transaction confirmation channel closed unexpectedly".to_string(),
            ));
        }
        Err(_) => {
            clear_inflight().await;
            return Err(TransactionError::Timeout(
                "Transaction timed out waiting for confirmation (120s)".to_string(),
            ));
        }
    };

    if !response.approved {
        return Err(TransactionError::Denied(
            "Transaction denied by user".to_string(),
        ));
    }

    Ok(())
}

/// Called by the Tauri command when the frontend responds to the transaction dialog.
pub async fn respond_to_transaction(request_id: String, approved: bool) -> Result<(), String> {
    let mut inflight = INFLIGHT.lock().await;
    match inflight.take() {
        Some(txn) => {
            if txn.request_id != request_id {
                *inflight = Some(txn);
                return Err("Request ID mismatch — stale or invalid response".to_string());
            }
            if txn.tx.send(TxnDialogResponse { approved }).is_err() {
                return Err(
                    "Transaction confirmation channel closed — request is no longer active"
                        .to_string(),
                );
            }
            Ok(())
        }
        None => Err("No transaction awaiting confirmation".to_string()),
    }
}

/// Deny and clear any in-flight transaction dialog, whoever asked for it (used when a
/// dialog times out or its channel is gone).
pub async fn clear_inflight() {
    let mut inflight = INFLIGHT.lock().await;
    if let Some(txn) = inflight.take() {
        deny_and_log(txn);
    }
}

/// Deny and clear the in-flight transaction dialog only if it was raised by `origin`.
///
/// The MCP server calls this on shutdown so an agent's pending request doesn't outlive
/// the server; an in-app send that happens to have its dialog open at the same time
/// must not be knocked over by that.
pub async fn clear_inflight_from(origin: SendOrigin) {
    let mut inflight = INFLIGHT.lock().await;
    match inflight.take() {
        Some(txn) if txn.origin == origin => deny_and_log(txn),
        other => *inflight = other,
    }
}

fn deny_and_log(txn: InFlightTxn) {
    drop(txn.tx.send(TxnDialogResponse { approved: false }));
    warn!(
        target: LOG_TARGET_APP_LOGIC,
        "send gate: cleared in-flight transaction dialog (origin={}, request_id={})",
        txn.origin.as_str(),
        txn.request_id
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serial_test::serial;
    use tari_transaction_components::tari_amount::MicroMinotari;

    // =========================================================================
    // Error codes
    // =========================================================================

    #[test]
    fn a_burn_is_never_abandoned_without_a_change_output() {
        let burn = StalledTransaction {
            tx_id: "12".to_string(),
            amount: 1,
            burn_commitment: Some("ab".repeat(32)),
        };
        let error = check_abandon(&burn, true).expect_err("refused");
        assert_eq!(error.code(), "abandon_burn_unreconcilable");
        assert!(check_abandon(&burn, false).is_ok());

        let send = StalledTransaction {
            burn_commitment: None,
            ..burn
        };
        assert!(check_abandon(&send, true).is_ok());
    }

    #[test]
    fn node_text_cannot_pass_for_an_error_code() {
        let from_node = anyhow::anyhow!(
            "Transaction not accepted: denied by user; PIN entry cancelled; Not enough funds for a change output"
        );
        let error = wallet_failure("Burn failed", from_node);
        assert_eq!(error.code(), "wallet_error");
        assert!(
            error.to_command_error().starts_with("[wallet_error] "),
            "{}",
            error.to_command_error()
        );
    }

    #[test]
    fn error_codes_come_from_the_error_types() {
        let cancelled = anyhow::Error::new(PinCancelled).context("Failed to sign");
        assert_eq!(
            wallet_failure("Transaction failed", cancelled).code(),
            "pin_cancelled"
        );

        let no_change = anyhow::Error::new(UtxoSelectionError::ChangeNotAffordable {
            shortfall: MicroMinotari(61),
        })
        .context("Failed to create unsigned transaction");
        let error = wallet_failure("Transaction failed", no_change);
        assert_eq!(error.code(), "change_not_affordable");
        assert!(error.to_string().contains("change output"), "{error}");

        let not_stalled = anyhow::Error::new(AbandonSendError::NotStalled {
            tx_id: 12u64.into(),
            attempts: 1,
        });
        assert_eq!(
            wallet_failure("Abandon failed", not_stalled).code(),
            "abandon_not_pending"
        );

        let denied = TransactionError::Denied("Transaction denied by user".to_string());
        assert_eq!(
            denied.to_command_error(),
            "[denied] Transaction denied by user"
        );
    }

    // =========================================================================
    // Gate policy
    // =========================================================================

    #[test]
    fn app_origin_confirms_only_without_pin() {
        assert!(
            SendOrigin::App.requires_confirmation(false),
            "a send with no PIN configured must be confirmed"
        );
        assert!(
            !SendOrigin::App.requires_confirmation(true),
            "with a PIN configured the PIN prompt is the gate, no second dialog"
        );
    }

    #[test]
    fn mcp_origin_always_confirms() {
        assert!(SendOrigin::Mcp.requires_confirmation(true));
        assert!(SendOrigin::Mcp.requires_confirmation(false));
    }

    #[test]
    fn mcp_and_tapplet_sends_are_rate_limited() {
        assert!(SendOrigin::Mcp.enforces_rate_limit());
        assert!(!SendOrigin::App.enforces_rate_limit());
        assert!(SendOrigin::Tapplet.enforces_rate_limit());
    }

    #[test]
    fn tapplet_origin_confirms_like_the_app() {
        assert!(SendOrigin::Tapplet.requires_confirmation(false));
        assert!(!SendOrigin::Tapplet.requires_confirmation(true));
    }

    #[test]
    fn spend_kind_shows_the_user_what_the_funds_go_to() {
        let send = SpendKind::Send {
            destination: "addr".to_string(),
        };
        let burn = SpendKind::Burn {
            claim_public_key: "claimkey".to_string(),
        };
        assert_eq!(send.as_str(), "send");
        assert_eq!(burn.as_str(), "burn");
        assert_eq!(send.counterparty(), "addr");
        assert_eq!(burn.counterparty(), "claimkey");
        assert_eq!(send.currency(), "XTM");
        assert_eq!(burn.currency(), "XTM");
        assert_eq!(
            SpendKind::Abandon {
                tx_id: "12".to_string(),
                accept_unreconcilable: false,
                is_burn: true,
            }
            .currency(),
            "XTM"
        );
        assert!(matches!(
            send.pin_context(SendOrigin::App, 1, None, false)
                .with_fee(25),
            PinPromptContext::Send {
                amount_micro_minotari: 1,
                fee_micro_minotari: Some(25),
                ..
            }
        ));
        assert!(matches!(
            send.pin_context(SendOrigin::Tapplet, 1, None, false),
            PinPromptContext::Send { origin, .. } if origin == "tapplet"
        ));
        assert!(matches!(
            burn.pin_context(SendOrigin::App, 2, Some("memo".to_string()), false),
            PinPromptContext::Burn { amount_micro_minotari: 2, ref claim_public_key, payment_id: Some(_) }
                if claim_public_key == "claimkey"
        ));
    }

    #[test]
    fn l2_send_asks_about_the_l2_address_in_tari() {
        let send = SpendKind::L2Send {
            destination: "otl_esm_addr".to_string(),
            account: "component_abc".to_string(),
            pay_ref: None,
            visibility: L2TransferVisibility::Private,
        };
        assert_eq!(send.as_str(), "l2_send");
        assert_eq!(send.counterparty(), "otl_esm_addr");
        assert_eq!(send.currency(), "TARI");
        assert_eq!(
            SpendKind::Send {
                destination: "addr".to_string()
            }
            .currency(),
            "XTM"
        );
        assert!(matches!(
            send.pin_context(SendOrigin::App, 3, None, false),
            PinPromptContext::L2Send { amount_micro_minotari: 3, ref destination, ref account, pay_ref: None, ref origin, visibility: L2TransferVisibility::Private, fee_micro_minotari: None }
                if destination == "otl_esm_addr" && account == "component_abc" && origin == "app"
        ));
    }

    #[test]
    fn l2_send_pin_prompt_shows_a_tapplet_origin_and_the_pay_ref() {
        let send = SpendKind::L2Send {
            destination: "otl_esm_addr".to_string(),
            account: "component_abc".to_string(),
            pay_ref: Some("bridge-ref".to_string()),
            visibility: L2TransferVisibility::Private,
        };
        assert!(matches!(
            send.pin_context(SendOrigin::Tapplet, 3, None, false),
            PinPromptContext::L2Send { pay_ref: Some(ref pay_ref), ref origin, visibility: L2TransferVisibility::Private, .. }
                if pay_ref == "bridge-ref" && origin == "tapplet"
        ));
    }

    #[test]
    fn l2_send_pin_prompt_carries_public_visibility() {
        let send = SpendKind::L2Send {
            destination: "otl_esm_addr".to_string(),
            account: "component_abc".to_string(),
            pay_ref: None,
            visibility: L2TransferVisibility::Public,
        };
        assert!(matches!(
            send.pin_context(SendOrigin::App, 5, None, false),
            PinPromptContext::L2Send {
                amount_micro_minotari: 5,
                visibility: L2TransferVisibility::Public,
                ..
            }
        ));
    }

    #[test]
    fn l2_claim_asks_about_the_burn_commitment_in_tari() {
        let claim = SpendKind::L2Claim {
            commitment: "dae29ac8".to_string(),
        };
        assert_eq!(claim.as_str(), "l2_claim");
        assert_eq!(claim.counterparty(), "dae29ac8");
        assert_eq!(claim.currency(), "TARI");
        assert!(matches!(
            claim.pin_context(SendOrigin::App, 4, None, false).with_fee(7),
            PinPromptContext::L2Claim { amount_micro_minotari: 4, ref commitment, fee_micro_minotari: Some(7) }
                if commitment == "dae29ac8"
        ));
    }

    fn l2_convert(conversion: Conversion) -> SpendKind {
        SpendKind::L2Convert {
            conversion,
            account: "component_abc".to_string(),
            address: "otl_esm_own".to_string(),
        }
    }

    #[test]
    fn l2_shield_asks_about_the_own_address_in_tari() {
        let shield = l2_convert(Conversion::Shield);
        assert_eq!(shield.as_str(), "l2_shield");
        assert_eq!(shield.counterparty(), "otl_esm_own");
        assert_eq!(shield.currency(), "TARI");
        assert!(matches!(
            shield.pin_context(SendOrigin::App, 5, None, false).with_fee(9),
            PinPromptContext::L2Shield { amount_micro_minotari: 5, ref account, ref address, fee_micro_minotari: Some(9) }
                if account == "component_abc" && address == "otl_esm_own"
        ));
    }

    #[test]
    fn l2_unshield_asks_about_the_own_address_in_tari() {
        let unshield = l2_convert(Conversion::Unshield);
        assert_eq!(unshield.as_str(), "l2_unshield");
        assert_eq!(unshield.counterparty(), "otl_esm_own");
        assert_eq!(unshield.currency(), "TARI");
        assert!(matches!(
            unshield.pin_context(SendOrigin::App, 6, None, false).with_fee(10),
            PinPromptContext::L2Unshield { amount_micro_minotari: 6, ref account, ref address, fee_micro_minotari: Some(10) }
                if account == "component_abc" && address == "otl_esm_own"
        ));
    }

    #[test]
    fn l2_conversion_pin_prompts_serialize_as_the_frontend_reads_them() {
        let shield = l2_convert(Conversion::Shield)
            .pin_context(SendOrigin::App, 1_500_000, None, false)
            .with_fee(2_000);
        assert_eq!(
            serde_json::to_value(shield).expect("serializes"),
            serde_json::json!({
                "kind": "l2_shield",
                "amount_micro_minotari": 1_500_000,
                "account": "component_abc",
                "address": "otl_esm_own",
                "fee_micro_minotari": 2_000,
            })
        );
        let unshield =
            l2_convert(Conversion::Unshield).pin_context(SendOrigin::App, 1, None, false);
        assert_eq!(
            serde_json::to_value(unshield).expect("serializes")["kind"],
            "l2_unshield"
        );
    }

    #[test]
    fn test_supported_networks_allow_l2() {
        assert!(network_supports_l2(Network::Esmeralda));
        assert!(network_supports_l2(Network::MainNet));
        assert!(network_supports_l2(Network::LocalNet));
        for network in [Network::StageNet, Network::NextNet, Network::Igor] {
            assert!(!network_supports_l2(network), "{network} must not offer L2");
        }
    }

    async fn flag_on() -> Result<bool, String> {
        Ok(true)
    }
    async fn flag_off() -> Result<bool, String> {
        Ok(false)
    }
    async fn flag_error() -> Result<bool, String> {
        Err("features request timed out".to_string())
    }
    async fn flag_not_asked() -> Result<bool, String> {
        panic!("the L2 access flags must only be read on MainNet")
    }

    #[tokio::test]
    async fn test_l2_requires_pin_on_supported_networks() {
        for network in [Network::Esmeralda, Network::LocalNet] {
            assert!(
                check_l2_allowed_with(network, true, flag_not_asked)
                    .await
                    .is_ok()
            );
            assert!(matches!(
                check_l2_allowed_with(network, false, flag_not_asked).await,
                Err(TransactionError::NoPinConfigured(_))
            ));
        }
        assert!(
            check_l2_allowed_with(Network::MainNet, true, flag_on)
                .await
                .is_ok()
        );
        assert!(matches!(
            check_l2_allowed_with(Network::MainNet, false, flag_on).await,
            Err(TransactionError::NoPinConfigured(_))
        ));
        for network in [Network::Igor, Network::StageNet, Network::NextNet] {
            assert!(matches!(
                check_l2_allowed_with(network, true, flag_not_asked).await,
                Err(TransactionError::Disabled(_))
            ));
        }
    }

    #[tokio::test]
    async fn test_mainnet_l2_refused_without_an_access_flag() {
        for pin in [true, false] {
            let error = check_l2_allowed_with(Network::MainNet, pin, flag_off)
                .await
                .expect_err("refused without a flag");
            assert_eq!(error.code(), "disabled", "{error}");
        }
    }

    #[tokio::test]
    async fn test_mainnet_l2_refused_when_the_flags_cannot_be_read() {
        for pin in [true, false] {
            let error = check_l2_allowed_with(Network::MainNet, pin, flag_error)
                .await
                .expect_err("fails closed");
            assert_eq!(error.code(), "disabled", "{error}");
        }
    }

    #[test]
    fn test_either_access_flag_opens_mainnet_l2() {
        let opens = |features: &[&str]| {
            l2_access_flag_on(&features.iter().map(|f| f.to_string()).collect::<Vec<_>>())
        };
        assert!(opens(&["ootle-wallet-available"]));
        assert!(opens(&["ootle-mainnet-live"]));
        assert!(opens(&["polling", "ootle-mainnet-live"]));
        assert!(!opens(&[]));
        assert!(!opens(&["polling", "ootle-mainnet", "OOTLE-MAINNET-LIVE"]));
    }

    #[tokio::test]
    async fn test_l2_flag_cache_keeps_answers_but_not_errors() {
        let start = std::time::Instant::now();
        let mut cache = L2FlagCache::default();

        assert_eq!(
            cache.get_or_fetch(start, flag_error).await,
            Err("features request timed out".to_string())
        );
        assert!(cache.entry.is_none(), "an error is never cached");

        assert_eq!(cache.get_or_fetch(start, flag_off).await, Ok(false));
        let later = start + L2_FLAG_CACHE_TTL - Duration::from_secs(1);
        assert_eq!(cache.get_or_fetch(later, flag_not_asked).await, Ok(false));

        let expired = start + L2_FLAG_CACHE_TTL;
        assert_eq!(cache.get_or_fetch(expired, flag_on).await, Ok(true));
        assert_eq!(cache.get_or_fetch(expired, flag_not_asked).await, Ok(true));

        let expired_again = expired + L2_FLAG_CACHE_TTL;
        assert_eq!(
            cache.get_or_fetch(expired_again, flag_error).await,
            Err("features request timed out".to_string())
        );
        assert!(cache.entry.is_none(), "an error drops the stale answer");
    }

    #[test]
    fn origins_are_distinguishable_on_the_wire() {
        assert_eq!(SendOrigin::App.as_str(), "app");
        assert_eq!(SendOrigin::Mcp.as_str(), "mcp");
        assert!(SendOrigin::App.new_request_id().starts_with("app_tx_"));
        assert!(SendOrigin::Mcp.new_request_id().starts_with("mcp_tx_"));
        assert_eq!(SendOrigin::Tapplet.as_str(), "tapplet");
        assert!(
            SendOrigin::Tapplet
                .new_request_id()
                .starts_with("tapplet_tx_")
        );
        assert_ne!(
            SendOrigin::Mcp.new_request_id(),
            SendOrigin::Mcp.new_request_id(),
            "request ids must be unique per request"
        );
    }

    // Same Esmeralda address the send-validation tests use: no embedded payment id.
    const ESME_ONE_SIDED_ADDRESS: &str = "f25eNHz2YnBVKHaqNuacGyDFB321RwwCnTr4vb2SjQCgDZVXyNNthc7zftQKRDu6evLjvSUD8W5akpPMdhS4HQ9kF3g";
    // Exchange-style fixtures from the wallet send tests. They are not this wallet's
    // network, so the payload builder rejects them; the decoder still has to agree
    // with `Recipient::payment_id_bytes`.
    const MAINNET_MEXC_DEPOSIT_ADDRESS: &str = "165DUuzQoKG9BaBqprN3ZmsMRfvGHMwNwCpehJUqGoGLsSDtB535XA3PPzfRZhu2uYM9xfT8JsKoXEquWMr6XVwKK46oQHdBBjJg3sveDnoiE4cr2HBSyGx8qdxRoUEsbKsZD9f";
    const LOCALNET_DEPOSIT_ADDRESS: &str = "H6BhBUPxTJWtZVxhbExYLz623LRHXLKSaaVYZWXK2Yvn5jP4nufiUQzKo6fgHp2t3VuY6PiGGPubmynEDzxyXDXjAXPedBhZFgJT4dAVXEW1re";

    fn address_with_payment_id(payment_id: &[u8]) -> String {
        TariAddress::from_str(ESME_ONE_SIDED_ADDRESS)
            .unwrap()
            .with_memo_field_payment_id(payment_id.to_vec())
            .unwrap()
            .to_base58()
    }

    #[test]
    fn consent_keeps_the_typed_message_when_the_address_has_no_payment_id() {
        let kind = SpendKind::Send {
            destination: ESME_ONE_SIDED_ADDRESS.to_string(),
        };
        let consent = consent_payment_id(&kind, Some("invoice-42")).unwrap();
        assert_eq!(consent.payment_id.as_deref(), Some("invoice-42"));
        assert!(!consent.payment_id_overridden);
        assert!(matches!(
            kind.pin_context(
                SendOrigin::App,
                1,
                consent.payment_id.clone(),
                consent.payment_id_overridden,
            ),
            PinPromptContext::Send {
                payment_id: Some(ref id),
                payment_id_overridden: false,
                ..
            } if id == "invoice-42"
        ));

        let empty = consent_payment_id(&kind, Some("")).unwrap();
        assert_eq!(empty.payment_id, None);
        assert!(!empty.payment_id_overridden);
    }

    #[test]
    fn consent_shows_an_embedded_payment_id_and_flags_a_different_message() {
        let kind = SpendKind::Send {
            destination: address_with_payment_id(b"PW-DEPOSIT-123"),
        };
        let replaced = consent_payment_id(&kind, Some("harmless note")).unwrap();
        assert_eq!(replaced.payment_id.as_deref(), Some("PW-DEPOSIT-123"));
        assert!(replaced.payment_id_overridden);
        assert!(matches!(
            kind.pin_context(
                SendOrigin::Mcp,
                9,
                replaced.payment_id.clone(),
                replaced.payment_id_overridden,
            ),
            PinPromptContext::Send {
                payment_id: Some(ref id),
                payment_id_overridden: true,
                ..
            } if id == "PW-DEPOSIT-123"
        ));

        // A blank Message is not what the address embeds, so the screen still says so.
        let blank = consent_payment_id(&kind, None).unwrap();
        assert_eq!(blank.payment_id.as_deref(), Some("PW-DEPOSIT-123"));
        assert!(blank.payment_id_overridden);

        let same = consent_payment_id(&kind, Some("PW-DEPOSIT-123")).unwrap();
        assert_eq!(same.payment_id.as_deref(), Some("PW-DEPOSIT-123"));
        assert!(!same.payment_id_overridden);
    }

    #[test]
    fn consent_shows_a_binary_embedded_payment_id_as_hex() {
        let bytes = vec![0xff; 32];
        let destination = address_with_payment_id(&bytes);
        let kind = SpendKind::Send {
            destination: destination.clone(),
        };
        let consent = consent_payment_id(&kind, Some("typed")).unwrap();
        let expected = format!("0x{}", hex::encode(&bytes));
        assert_eq!(consent.payment_id.as_deref(), Some(expected.as_str()));
        assert!(consent.payment_id_overridden);

        let recipient = Recipient {
            address: TariAddress::from_str(&destination).unwrap(),
            amount: MicroMinotari(1_000),
            payment_id: Some("typed".to_string()),
        };
        assert_eq!(
            recipient.payment_id_bytes().as_deref(),
            Some(bytes.as_slice())
        );
    }

    #[test]
    fn typing_the_hex_of_a_binary_payment_id_still_flags_the_override() {
        let bytes = vec![0xde, 0xad, 0xbe, 0xef];
        let kind = SpendKind::Send {
            destination: address_with_payment_id(&bytes),
        };
        let consent = consent_payment_id(&kind, Some("0xdeadbeef")).unwrap();
        assert_eq!(consent.payment_id.as_deref(), Some("0xdeadbeef"));
        assert!(consent.payment_id_overridden);
    }

    #[test]
    fn a_text_payment_id_that_reads_as_hex_is_shown_as_text() {
        // UTF-8 "deadbeef" must not look like the binary bytes de ad be ef.
        let kind = SpendKind::Send {
            destination: address_with_payment_id(b"deadbeef"),
        };
        let consent = consent_payment_id(&kind, Some("deadbeef")).unwrap();
        assert_eq!(consent.payment_id.as_deref(), Some("deadbeef"));
        assert!(!consent.payment_id_overridden);
    }

    #[test]
    fn payment_id_text_that_is_not_printable_ascii_is_shown_as_hex() {
        for text in [
            "PW\u{202E}321",
            "PW\u{2066}ID",
            "PW\nID",
            "PW\u{200F}ID",
            "invoice-123\u{200B}",
            "invoice-123\u{200C}",
            "invoice-123\u{2060}",
            "invoice-123\u{E0041}",
            "café",
        ] {
            let kind = SpendKind::Send {
                destination: address_with_payment_id(text.as_bytes()),
            };
            let consent = consent_payment_id(&kind, None).unwrap();
            let expected = format!("0x{}", hex::encode(text.as_bytes()));
            assert_eq!(
                consent.payment_id.as_deref(),
                Some(expected.as_str()),
                "{text:?}"
            );
            assert!(consent.payment_id_overridden);
        }
    }

    #[test]
    fn a_real_exchange_address_payment_id_is_what_consent_shows() {
        let mexc = TariAddress::from_str(MAINNET_MEXC_DEPOSIT_ADDRESS).unwrap();
        let embedded = mexc.get_memo_field_payment_id_bytes();
        assert_eq!(embedded.len(), 32);
        let effective = effective_payment_id(&mexc, Some("typed message"));
        let expected = format!("0x{}", hex::encode(&embedded));
        assert_eq!(effective.payment_id.as_deref(), Some(expected.as_str()));
        assert!(effective.payment_id_overridden);

        let localnet = TariAddress::from_str(LOCALNET_DEPOSIT_ADDRESS).unwrap();
        let effective = effective_payment_id(&localnet, None);
        assert_eq!(effective.payment_id.as_deref(), Some("PW-DEPOSIT-123"));
        assert!(effective.payment_id_overridden);

        // The payload builder refuses an address the send itself would refuse.
        let kind = SpendKind::Send {
            destination: MAINNET_MEXC_DEPOSIT_ADDRESS.to_string(),
        };
        assert!(matches!(
            consent_payment_id(&kind, Some("typed")),
            Err(TransactionError::InvalidAddress(_))
        ));
    }

    #[test]
    fn burns_still_show_the_typed_payment_id() {
        let kind = SpendKind::Burn {
            claim_public_key: "ab".repeat(32),
        };
        let consent = consent_payment_id(&kind, Some("memo")).unwrap();
        assert_eq!(consent.payment_id.as_deref(), Some("memo"));
        assert!(!consent.payment_id_overridden);
        assert!(matches!(
            kind.pin_context(
                SendOrigin::App,
                2,
                consent.payment_id.clone(),
                consent.payment_id_overridden,
            ),
            PinPromptContext::Burn {
                payment_id: Some(ref id),
                ..
            } if id == "memo"
        ));
    }

    // =========================================================================
    // parse_amount
    // =========================================================================

    #[test]
    fn parse_amount_valid_integer() {
        assert_eq!(parse_amount("1").expect("valid amount"), 1_000_000);
    }

    #[test]
    fn parse_amount_valid_decimal() {
        assert_eq!(parse_amount("1.5").expect("valid amount"), 1_500_000);
    }

    #[test]
    fn parse_amount_rejects_zero() {
        let err = parse_amount("0").expect_err("zero must be rejected");
        assert!(matches!(err, TransactionError::InvalidAmount(_)));
        assert!(err.to_string().contains("greater than zero"));
    }

    #[test]
    fn parse_amount_rejects_garbage() {
        let err = parse_amount("not_a_number").expect_err("garbage must be rejected");
        assert!(err.to_string().contains("Invalid amount"));
    }

    #[test]
    fn parse_amount_rejects_negative() {
        assert!(parse_amount("-1").is_err());
    }

    // =========================================================================
    // L2 pay reference
    // =========================================================================

    fn ootle_address() -> OotleAddress {
        let key =
            tari_template_lib::prelude::RistrettoPublicKeyBytes::try_from([1u8; 32].as_slice())
                .expect("key bytes");
        OotleAddress::new(tari_ootle_wallet_sdk::Network::Esmeralda, key, key)
    }

    fn memo_pay_ref(memo: &Memo) -> Vec<u8> {
        memo.as_destination_tag()
            .expect("memo has a pay ref")
            .to_vec()
    }

    #[test]
    fn l2_send_memo_carries_an_explicit_pay_ref() {
        let pay_ref = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let (shown, memo) = l2_send_memo(
            Some(pay_ref),
            &ootle_address(),
            L2TransferVisibility::Private,
        )
        .expect("valid pay ref")
        .expect("a memo");
        assert_eq!(shown, pay_ref);
        assert_eq!(memo_pay_ref(&memo), pay_ref.as_bytes());
    }

    #[test]
    fn l2_send_memo_falls_back_to_the_address_pay_ref() {
        let embedded = DestinationTag::new_checked(b"from-address".as_slice()).expect("pay ref");
        let address = ootle_address().with_destination_tag(embedded);

        let (shown, memo) = l2_send_memo(None, &address, L2TransferVisibility::Private)
            .expect("no pay ref")
            .expect("a memo");
        assert_eq!(shown, "from-address");
        assert_eq!(memo_pay_ref(&memo), b"from-address");

        let (_, same) = l2_send_memo(
            Some("from-address"),
            &address,
            L2TransferVisibility::Private,
        )
        .expect("same pay ref")
        .expect("a memo");
        assert_eq!(memo_pay_ref(&same), b"from-address");
    }

    #[test]
    fn l2_send_memo_rejects_a_pay_ref_that_differs_from_the_address_one() {
        let embedded = DestinationTag::new_checked(b"from-address".as_slice()).expect("pay ref");
        let address = ootle_address().with_destination_tag(embedded);
        let err = l2_send_memo(Some("explicit"), &address, L2TransferVisibility::Private)
            .expect_err("rejected");
        assert!(matches!(err, TransactionError::InvalidAddress(_)));
    }

    #[test]
    fn l2_send_memo_shows_a_pay_ref_that_is_not_printable_ascii_in_hex() {
        for bytes in [
            vec![0xff, 0xfe, b'a'],
            "café".as_bytes().to_vec(),
            "ref\u{200D}".as_bytes().to_vec(),
            "line\nbreak".as_bytes().to_vec(),
        ] {
            let embedded = DestinationTag::new_checked(bytes.clone()).expect("pay ref");
            let address = ootle_address().with_destination_tag(embedded);
            let (shown, memo) = l2_send_memo(None, &address, L2TransferVisibility::Private)
                .expect("the recipient's bytes are sent")
                .expect("a memo");
            assert_eq!(memo_pay_ref(&memo), bytes.as_slice());
            assert_eq!(shown, format!("0x{}", hex::encode(&bytes)), "{bytes:?}");
        }
    }

    #[test]
    fn tapplet_amounts_stay_within_what_the_pin_prompt_shows_exactly() {
        assert!(check_tapplet_amount(MAX_TAPPLET_AMOUNT).is_ok());
        let err =
            check_tapplet_amount(MAX_TAPPLET_AMOUNT + 1).expect_err("too large for the prompt");
        assert!(matches!(err, TransactionError::InvalidAmount(_)));
    }

    #[test]
    fn tapplet_pay_refs_must_be_uuid_v4() {
        let v4 = "3f2b8c1e-9a4d-4e6f-8b2a-1c3d5e7f9a0b";
        assert!(check_tapplet_pay_ref(Some(v4)).is_ok());
        assert!(check_tapplet_pay_ref(Some(&v4.to_uppercase())).is_ok());
        for bad in [
            None,
            Some("not-a-uuid"),
            Some("3f2b8c1e9a4d4e6f8b2a1c3d5e7f9a0b"),
            Some("{3f2b8c1e-9a4d-4e6f-8b2a-1c3d5e7f9a0b}"),
            Some("3f2b8c1e-9a4d-1e6f-8b2a-1c3d5e7f9a0b"),
            Some("3f2b8c1e-9a4d-4e6f-cb2a-1c3d5e7f9a0b"),
        ] {
            let err = check_tapplet_pay_ref(bad).expect_err("refused");
            assert!(
                matches!(err, TransactionError::InvalidAddress(_)),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn l2_send_memo_is_empty_without_any_pay_ref() {
        for visibility in [L2TransferVisibility::Private, L2TransferVisibility::Public] {
            assert!(
                l2_send_memo(None, &ootle_address(), visibility)
                    .expect("ok")
                    .is_none()
            );
        }
    }

    #[test]
    fn public_l2_send_rejects_explicit_and_embedded_pay_refs() {
        let embedded = DestinationTag::new_checked(b"bridge-order".as_slice()).expect("pay ref");
        let tagged_address = ootle_address().with_destination_tag(embedded);
        for (pay_ref, address) in [
            (Some("bridge-order"), ootle_address()),
            (None, tagged_address),
        ] {
            let err = l2_send_memo(pay_ref, &address, L2TransferVisibility::Public)
                .expect_err("public send cannot carry a pay reference");
            assert!(matches!(err, TransactionError::InvalidAddress(_)));
        }
    }

    #[test]
    fn l2_send_memo_rejects_an_empty_or_oversized_pay_ref() {
        let too_long = "a".repeat(DestinationTag::MAX_LEN + 1);
        for pay_ref in ["", too_long.as_str()] {
            let err = l2_send_memo(
                Some(pay_ref),
                &ootle_address(),
                L2TransferVisibility::Private,
            )
            .expect_err("rejected");
            assert!(matches!(err, TransactionError::InvalidAddress(_)));
        }
        let longest = "a".repeat(DestinationTag::MAX_LEN);
        assert!(
            l2_send_memo(
                Some(&longest),
                &ootle_address(),
                L2TransferVisibility::Private
            )
            .is_ok()
        );
    }

    // =========================================================================
    // Confirmation plumbing
    // =========================================================================

    #[tokio::test]
    #[serial]
    async fn respond_to_transaction_no_inflight() {
        clear_inflight().await;

        let result = respond_to_transaction("test_id".to_string(), true).await;
        assert!(
            result
                .expect_err("no dialog is pending")
                .contains("No transaction awaiting confirmation")
        );
    }

    #[tokio::test]
    #[serial]
    async fn respond_to_transaction_mismatched_id() {
        let (tx, _rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::App,
                request_id: "correct_id".to_string(),
                tx,
            });
        }

        let result = respond_to_transaction("wrong_id".to_string(), true).await;
        assert!(
            result
                .expect_err("stale response must be rejected")
                .contains("Request ID mismatch")
        );

        clear_inflight().await;
    }

    #[tokio::test]
    #[serial]
    async fn respond_to_transaction_matching_id_approved() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::App,
                request_id: "match_id".to_string(),
                tx,
            });
        }

        respond_to_transaction("match_id".to_string(), true)
            .await
            .expect("matching id is accepted");

        assert!(rx.await.expect("response delivered").approved);
    }

    #[tokio::test]
    #[serial]
    async fn respond_to_transaction_denied() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::App,
                request_id: "deny_id".to_string(),
                tx,
            });
        }

        respond_to_transaction("deny_id".to_string(), false)
            .await
            .expect("matching id is accepted");

        assert!(!rx.await.expect("response delivered").approved);
    }

    #[tokio::test]
    #[serial]
    async fn await_confirmation_denied_is_an_error() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        drop(tx.send(TxnDialogResponse { approved: false }));

        let err = await_confirmation(rx).await.expect_err("denied");
        assert!(matches!(err, TransactionError::Denied(_)));
    }

    #[tokio::test]
    #[serial]
    async fn stopped_mcp_send_does_not_wait_for_consent_gate() {
        let permit = TXN_DIALOG_GATE.acquire().await.expect("gate open");
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            gated_send_with_cancel(
                GatedSendRequest {
                    origin: SendOrigin::Mcp,
                    request_id: "stopped_request".to_string(),
                    amount: "1".to_string(),
                    destination: "unused".to_string(),
                    payment_id: None,
                },
                Some(cancel),
            ),
        )
        .await
        .expect("cancelled sends don't wait for the gate");
        assert!(matches!(result, Err(TransactionError::Denied(_))));
        drop(permit);
    }

    #[tokio::test]
    #[serial]
    async fn cancelled_confirmation_clears_matching_dialog() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::Mcp,
                request_id: "cancelled_request".to_string(),
                tx,
            });
        }

        let cleanup_guard = InFlightCleanupGuard {
            request_id: "cancelled_request".to_string(),
        };
        let future = await_confirmation(rx);
        let mut future = Box::pin(future);
        assert!(
            tokio::time::timeout(Duration::from_millis(20), future.as_mut())
                .await
                .is_err()
        );
        drop(future);
        drop(cleanup_guard);

        assert!(INFLIGHT.lock().await.is_none());
        assert!(
            respond_to_transaction("cancelled_request".to_string(), true)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    #[serial]
    async fn await_confirmation_approved_is_ok() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        drop(tx.send(TxnDialogResponse { approved: true }));

        await_confirmation(rx).await.expect("approved");
    }

    #[tokio::test]
    #[serial]
    async fn await_confirmation_dropped_channel_is_an_error() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        drop(tx);

        let err = await_confirmation(rx).await.expect_err("channel closed");
        assert!(matches!(err, TransactionError::InternalError(_)));
    }

    // =========================================================================
    // clear_inflight
    // =========================================================================

    #[tokio::test]
    #[serial]
    async fn clear_inflight_with_pending() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::App,
                request_id: "clear_test".to_string(),
                tx,
            });
        }

        clear_inflight().await;

        assert!(
            !rx.await.expect("response delivered").approved,
            "clearing an in-flight dialog must deny, never approve"
        );
        assert!(INFLIGHT.lock().await.is_none());
    }

    #[tokio::test]
    #[serial]
    async fn clear_inflight_when_empty() {
        clear_inflight().await;
        // Should not panic on second call
        clear_inflight().await;

        assert!(INFLIGHT.lock().await.is_none());
    }

    #[tokio::test]
    #[serial]
    async fn clear_inflight_from_leaves_other_origin_alone() {
        let (tx, mut rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::App,
                request_id: "app_pending".to_string(),
                tx,
            });
        }

        clear_inflight_from(SendOrigin::Mcp).await;

        assert!(
            rx.try_recv().is_err(),
            "an MCP shutdown must not answer the app's dialog"
        );
        let still_pending = INFLIGHT.lock().await;
        assert_eq!(
            still_pending.as_ref().map(|txn| txn.request_id.as_str()),
            Some("app_pending")
        );
        drop(still_pending);

        clear_inflight().await;
    }

    #[tokio::test]
    #[serial]
    async fn clear_inflight_from_denies_matching_origin() {
        let (tx, rx) = tokio::sync::oneshot::channel::<TxnDialogResponse>();
        {
            let mut inflight = INFLIGHT.lock().await;
            *inflight = Some(InFlightTxn {
                origin: SendOrigin::Mcp,
                request_id: "mcp_pending".to_string(),
                tx,
            });
        }

        clear_inflight_from(SendOrigin::Mcp).await;

        assert!(!rx.await.expect("response delivered").approved);
        assert!(INFLIGHT.lock().await.is_none());
    }

    // =========================================================================
    // Gate permit
    // =========================================================================

    /// The permit must cover the whole send, not just the confirmation dialog: a second
    /// request has to wait until the first has released it, PIN or no PIN.
    #[tokio::test]
    #[serial]
    async fn gate_permit_serialises_sends() {
        let first = TXN_DIALOG_GATE.acquire().await.expect("gate open");

        let second =
            tokio::time::timeout(Duration::from_millis(50), TXN_DIALOG_GATE.acquire()).await;
        assert!(
            second.is_err(),
            "second send must block while the first holds the permit"
        );

        drop(first);

        let reacquired = tokio::time::timeout(Duration::from_millis(50), TXN_DIALOG_GATE.acquire())
            .await
            .expect("permit released")
            .expect("gate open");
        drop(reacquired);
    }

    /// A wallet reset must not start while a spend (a burn writing its proof) holds the permit.
    #[tokio::test]
    #[serial]
    async fn exclusive_permit_refused_while_a_spend_holds_the_gate() {
        let spend = TXN_DIALOG_GATE.acquire().await.expect("gate open");
        assert!(try_exclusive_permit().is_err());
        drop(spend);
        let reset = try_exclusive_permit().expect("gate free");
        assert!(
            TXN_DIALOG_GATE.try_acquire().is_err(),
            "reset holds the gate"
        );
        drop(reset);
    }
}
