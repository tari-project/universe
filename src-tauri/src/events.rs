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

use crate::{
    configs::config_wallet::WalletId,
    internal_wallet::TariAddressType,
    mining::gpu::miners::GpuCommonInformation,
    node::{node_adapter::NodeIdentity, node_manager::NodeType},
    ootle::L2TransferVisibility,
    setup::{listeners::AppModule, setup_manager::SetupPhase},
};

use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
};

#[derive(Clone, Debug, Serialize)]
pub enum EventType {
    WalletBalanceUpdate,          // ===================
    WalletScanningProgressUpdate, // ===================
    WalletTransactionsFound,
    WalletTransactionsCleared,
    WalletTransactionUpdated,
    L2WalletStateUpdate,
    L2NetworkStats,
    L2ClaimResult,
    BaseNodeUpdate,
    GpuDevicesUpdate,
    CpuPoolsStatsUpdate,
    GpuPoolsStatsUpdate,
    CpuMiningUpdate,
    GpuMiningUpdate,
    NewBlockHeight,
    CloseSplashscreen,
    DetectedDevices,
    RestartingPhases,
    AskForRestart,
    ShowReleaseNotes,
    CriticalProblem,
    OrphanedWalletRecovery,
    #[cfg(target_os = "windows")]
    SystemDependenciesLoaded,
    StuckOnOrphanChain,
    NetworkStatus,
    NodeTypeUpdate,
    ConfigCoreLoaded,
    ConfigUILoaded,
    ConfigWalletLoaded,
    ConfigMiningLoaded,
    ConfigPoolsLoaded,
    ConfigMcpLoaded,
    McpServerStatusUpdate,
    McpTransactionConfirmation,
    McpTransactionResult,
    BackgroundNodeSyncUpdate,
    ConnectionStatus,
    ExchangeIdChanged,
    DisabledPhases,
    ShouldShowExchangeMinerModal,
    SelectedTariAddressChanged,
    WalletUIModeChanged,
    #[cfg(target_os = "macos")]
    ShowKeyringDialog,
    CreatePin,
    EnterPin,
    ClosePinDialog,
    PinCreated,
    UpdateGpuDevicesSettings,
    PinLocked,
    SeedBackedUp,
    SetupProgressUpdate,
    UpdateTorEntryGuards,
    TorFallback,
    UpdateAppModuleStatus,
    UpdateSelectedMiner,
    AvailableMiners,
    UpdateCpuMinerControlsState,
    UpdateGpuMinerControlsState,
    OpenSettings,
    ShowEcoAlert,
    SetShowBatteryAlert,
    // Shutdown
    ShutdownModeSelectionRequested,
    FeedbackSurveyRequested,
    ShuttingDown,
}

#[derive(Clone, Debug, Serialize)]
pub struct UpdateAppModuleStatusPayload {
    pub module: AppModule,
    pub status: String,
    pub error_messages: HashMap<SetupPhase, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProgressTrackerUpdatePayload {
    pub phase_title: String,
    pub title: String,
    pub progress: f64,
    pub title_params: Option<HashMap<String, String>>,
    pub setup_phase: SetupPhase,
    pub is_completed: bool,
}

impl Hash for ProgressTrackerUpdatePayload {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.title.hash(state);
        self.progress.to_bits().hash(state);
        if let Some(params) = &self.title_params {
            params.hasher();
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct NetworkStatusPayload {
    pub download_speed: f64,
    pub upload_speed: f64,
    pub latency: f64,
    pub is_too_low: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct DetectedDevicesPayload {
    pub devices: Vec<GpuCommonInformation>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Event<T, E> {
    pub event_type: E,
    pub payload: T,
}

#[derive(Clone, Debug, Serialize)]
pub struct NewBlockHeightPayload {
    pub block_height: u64,
}

#[derive(Debug, Serialize, Clone)]
pub struct ShowReleaseNotesPayload {
    pub release_notes: String,
    pub is_app_update_available: bool,
    pub should_show_dialog: bool,
}

/// `title` and `description` are i18n keys the dialog runs through `t()`; `error_message` is
/// printed raw, so it carries only a short technical detail and never seed material.
#[derive(Debug, Serialize, Clone)]
pub struct CriticalProblemPayload {
    pub title: Option<String>,
    pub description: Option<String>,
    pub error_message: Option<String>,
}

/// Lets the payload travel as the error itself, so a failure that already knows what the user
/// should be told reaches the dialog without being flattened into an English string.
impl std::fmt::Display for CriticalProblemPayload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.error_message, &self.description) {
            (Some(detail), _) => write!(formatter, "{detail}"),
            (None, Some(description)) => write!(formatter, "{description}"),
            (None, None) => write!(formatter, "critical problem"),
        }
    }
}

impl std::error::Error for CriticalProblemPayload {}

/// A candidate Tari wallet discovered in the OS credential store after `config_wallet.json` was
/// wiped. Plain entries carry their derived Tari address immediately; PIN-protected entries keep
/// `tari_address_base58` and `tari_address_emoji` as `None` until unlocked with the old PIN.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct OrphanedWalletCandidate {
    pub id: WalletId,
    pub pin_protected: bool,
    pub tari_address_base58: Option<String>,
    pub tari_address_emoji: Option<String>,
}

/// Redacts wallet ids and full addresses from `Debug` output so `{:?}` never logs them.
impl std::fmt::Debug for OrphanedWalletCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrphanedWalletCandidate")
            .field("pin_protected", &self.pin_protected)
            .field("address_known", &self.tari_address_base58.is_some())
            .finish()
    }
}

/// Carried as the error from `InternalWallet::initialize_with_seed` when a wiped install still
/// has Tari wallet entries in the OS credential store, so `setup_manager` opens the dedicated
/// recovery dialog instead of the generic `CriticalProblemDialog`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct OrphanedWalletRecoveryPayload {
    pub candidates: Vec<OrphanedWalletCandidate>,
}

impl OrphanedWalletRecoveryPayload {
    pub fn plain_and_pin_counts(&self) -> (usize, usize) {
        let plain = self.candidates.iter().filter(|c| !c.pin_protected).count();
        let pin = self.candidates.len() - plain;
        (plain, pin)
    }
}

impl std::fmt::Display for OrphanedWalletRecoveryPayload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (plain, pin) = self.plain_and_pin_counts();
        write!(
            formatter,
            "Orphaned wallet keys found in credential store (plain={plain}, pin={pin})"
        )
    }
}

impl std::fmt::Debug for OrphanedWalletRecoveryPayload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, formatter)
    }
}

impl std::error::Error for OrphanedWalletRecoveryPayload {}

#[derive(Debug, Serialize, Clone)]
pub struct NodeTypeUpdatePayload {
    pub node_type: Option<NodeType>,
    pub node_identity: Option<NodeIdentity>,
    pub node_connection_address: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WalletScanningProgressUpdatePayload {
    pub scanned_height: u64,
    pub total_height: u64,
    pub progress: f64,
    pub is_initial_scan_complete: bool,
}

// TODO: Bring back connection status callback, was removed with removing setup screen and related logic
#[allow(dead_code)]
#[derive(Serialize, Clone, Debug)]
pub enum ConnectionStatusPayload {
    InProgress,
    Succeed,
    #[allow(dead_code)]
    Failed,
}

#[derive(Debug, Serialize, Clone)]
pub struct DisabledPhasesPayload {
    pub disabled_phases: Vec<SetupPhase>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TariAddressUpdatePayload {
    pub tari_address_base58: String,
    pub tari_address_emoji: String,
    pub tari_address_type: TariAddressType,
}

#[derive(Debug, Serialize, Clone)]
pub struct McpServerStatusPayload {
    pub running: bool,
    pub port: Option<u16>,
    /// Why the last start attempt failed, if it did.
    pub error: Option<crate::mcp::commands::McpSettingsError>,
}

#[derive(Debug, Serialize, Clone)]
pub struct McpTransactionConfirmationPayload {
    pub request_id: String,
    /// `"send"`, `"burn"`, `"l2_send"`, `"l2_claim"`, `"l2_shield"`, `"l2_unshield"` or
    /// `"abandon"`; decides how `destination` is labelled in the dialog.
    pub kind: String,
    /// The recipient address for a send, the L2 claim public key (hex) for a burn, the
    /// Ootle address for an L2 send, the burn commitment (hex) for an L2 claim, the
    /// account's own Ootle address for an L2 shield or unshield.
    pub destination: String,
    pub amount_micro_minotari: u64,
    pub amount_display: String,
    /// Which caller asked for the transaction: `"app"` (in-app UI, tapplet bridge,
    /// anything reaching the Tauri command) or `"mcp"` (MCP transaction tool).
    pub origin: String,
    /// Payment id the transaction will carry. For an L1 send this is the address's
    /// embedded id when it has one, otherwise the caller's Message. Text is shown as
    /// text; binary ids, or text with control or bidi characters, are `0x` hex.
    pub payment_id: Option<String>,
    /// The destination address replaced the caller's Message with its own payment id.
    pub payment_id_overridden: bool,

    /// For an abandon: the user accepted that it has no change output to recognise it by.
    pub accept_unreconcilable: bool,
    /// For an abandon: it is a burn to L2.
    pub is_burn: bool,

    pub fee_micro_minotari: Option<u64>,
    pub l2_visibility: Option<L2TransferVisibility>,
}

/// Optional context attached to the `EnterPin` event so the PIN dialog can tell the
/// user *what* they are authorising instead of asking for a PIN out of the blue.
#[derive(Debug, Serialize, Clone)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PinPromptContext {
    /// An L1 send. `origin` is `"app"`, `"mcp"` or `"tapplet"`.
    Send {
        amount_micro_minotari: u64,
        destination: String,
        /// Payment id the send will carry: the address's embedded id when it has one,
        /// otherwise the caller's Message. Text is shown as text; anything else is `0x` hex.
        payment_id: Option<String>,
        /// The destination address replaced the caller's Message with its own payment id.
        payment_id_overridden: bool,
        origin: String,
        fee_micro_minotari: Option<u64>,
    },
    /// Burning L1 funds to be claimed on L2 by `claim_public_key`.
    Burn {
        amount_micro_minotari: u64,
        claim_public_key: String,
        payment_id: Option<String>,
    },
    /// The wallet details are missing from the config and are being rebuilt from the stored seed.
    RestoreWalletDetails,
    /// The stored seed is PIN-protected although the config says no PIN is set.
    SeedNeedsPin,
    /// One-time ask at startup: the Monero seed is still on the legacy PIN cipher and needs
    /// the PIN to move to the current one.
    SecurityUpgrade,
    /// Unlocking (or first enabling) the L2 wallet.
    L2Unlock,
    /// Revealing the L2 seed words.
    L2SeedExport,
    /// Replacing the L2 wallet with imported seed words.
    L2SeedImport,
    /// Replacing the L2 wallet with one restored from the L1 seed.
    L2SeedReset,
    /// Sending XTR (micro units) on L2 from `account` to the Ootle address `destination`.
    /// `origin` is `"app"` or `"tapplet"`. The fee is set once the dry run has priced the
    /// transaction.
    L2Send {
        amount_micro_minotari: u64,
        destination: String,
        account: String,
        pay_ref: Option<String>,
        origin: String,
        visibility: L2TransferVisibility,
        fee_micro_minotari: Option<u64>,
    },
    /// Claiming an L1 burn of `amount_micro_minotari` on L2, `commitment` (hex) being the
    /// burn. The fee comes out of the amount.
    L2Claim {
        amount_micro_minotari: u64,
        commitment: String,
        fee_micro_minotari: Option<u64>,
    },
    /// Moving XTR (micro units) of `account`'s own funds from its revealed balance to its
    /// confidential one. `address` is the account's Ootle address. The fee comes out of the
    /// revealed balance and is set once the dry run has priced the transaction.
    L2Shield {
        amount_micro_minotari: u64,
        account: String,
        address: String,
        fee_micro_minotari: Option<u64>,
    },
    /// [`Self::L2Shield`] the other way: confidential to revealed, the fee coming out of the
    /// confidential balance.
    L2Unshield {
        amount_micro_minotari: u64,
        account: String,
        address: String,
        fee_micro_minotari: Option<u64>,
    },
    /// Abandoning stalled send or burn `tx_id`, which hands its inputs back.
    Abandon {
        amount_micro_minotari: u64,
        tx_id: String,
        /// The user accepted that it has no change output to recognise it by.
        accept_unreconcilable: bool,
        is_burn: bool,
    },
}

impl PinPromptContext {
    /// Sets the fee a send, L2 claim or L2 conversion will pay. Other contexts are left as
    /// they are.
    pub fn with_fee(mut self, fee: u64) -> Self {
        if let Self::Send {
            fee_micro_minotari, ..
        }
        | Self::L2Send {
            fee_micro_minotari, ..
        }
        | Self::L2Claim {
            fee_micro_minotari, ..
        }
        | Self::L2Shield {
            fee_micro_minotari, ..
        }
        | Self::L2Unshield {
            fee_micro_minotari, ..
        } = &mut self
        {
            *fee_micro_minotari = Some(fee);
        }
        self
    }
}

/// Payload of the `CreatePin` and `EnterPin` events. The frontend echoes `id` in its
/// `pin-dialog-response`, so an answer meant for one prompt can't satisfy another.
#[derive(Debug, Serialize, Clone)]
pub struct PinPromptPayload {
    pub id: u64,
    pub context: Option<PinPromptContext>,
}

#[derive(Debug, Serialize, Clone)]
pub struct McpTransactionResultPayload {
    pub request_id: String,
    pub success: bool,
    pub error: Option<String>,
}
