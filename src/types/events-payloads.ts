import { GpuDevice } from './app-status';

export enum SetupPhase {
    Core = 'Core',
    CpuMining = 'CpuMining',
    GpuMining = 'GpuMining',
    Wallet = 'Wallet',
    Node = 'Node',
}

export enum TariAddressType {
    Internal = 0,
    External = 1,
}

export enum WalletUIMode {
    Standard = 'Standard',
    Seedless = 'Seedless',
    ExchangeSpecificMiner = 'ExchangeSpecificMiner',
}

export interface TariAddressUpdatePayload {
    tari_address_base58: string;
    tari_address_emoji: string;
    tari_address_type: TariAddressType;
}

export interface WalletScanningProgressUpdatePayload {
    scanned_height: number;
    total_height: number;
    progress: number;
    is_initial_scan_complete: boolean;
}

export interface DetectedDevicesPayload {
    devices: GpuDevice[];
}

export interface CriticalProblemPayload {
    title?: string;
    description?: string;
    error_message?: string;
}

export interface OrphanedWalletCandidate {
    wallet_id: string;
    redacted_address: string;
    full_address: string;
}

export interface OrphanedWalletRecoveryPayload {
    plain_candidates: OrphanedWalletCandidate[];
    pin_protected_count: number;
}

export interface ShowReleaseNotesPayload {
    release_notes: string;
    is_app_update_available: boolean;
    should_show_dialog: boolean;
}

export interface NodeTypeUpdatePayload {
    node_type?: 'Local' | 'Remote' | 'RemoteUntilLocal' | 'LocalAfterRemote';
    node_identity?: {
        public_key: string;
        public_addresses: string[];
    };
    node_connection_address?: string;
}

export type BackgroundNodeSyncUpdatePayload =
    | {
          step: 'Startup';
          initial_connected_peers: number;
          required_peers: number;
      }
    | {
          step: 'Header';
          local_header_height: number;
          tip_header_height: number;
          local_block_height: number;
          tip_block_height: number;
      }
    | {
          step: 'Block';
          local_header_height: number;
          tip_header_height: number;
          local_block_height: number;
          tip_block_height: number;
      }
    | {
          step: 'Done';
      };

export type ConnectionStatusPayload = 'InProgress' | 'Succeed' | 'Failed';

export interface ProgressTrackerUpdatePayload {
    phase_title: string;
    title: string;
    progress: number;
    title_params: Record<string, string>;
    setup_phase: SetupPhase;
    is_completed: boolean;
}

export enum GpuMinerType {
    LolMiner = 'LolMiner',
    TariMiner = 'TariMiner',
}

export enum GpuMinerFeature {
    SoloMining = 'SoloMining',
    PoolMining = 'PoolMining',
    DeviceExclusion = 'DeviceExclusion',
    SingleDeviceMining = 'SingleDeviceMining',
    MiningIntensity = 'MiningIntensity',
    EngineSelection = 'EngineSelection',
}

export enum MiningAlgorithm {
    C29 = 'C29',
    RandomX = 'RandomX',
}

export enum MinerControlsState {
    Initiated = 'Initiated',
    Started = 'Started',
    Stopped = 'Stopped',
    Restarting = 'Restarting',
    Idle = 'Idle',
}

export interface GpuMiner {
    miner_type: GpuMinerType;
    features: GpuMinerFeature[];
    supported_algorithms: MiningAlgorithm[];
    is_healthy: boolean;
    last_error?: string;
}

/** Which caller asked for a transaction: the in-app UI, the MCP tool or the tapplet signer. */
export type TransactionOrigin = 'app' | 'mcp' | 'tapplet';

/**
 * Optional context attached to the `EnterPin` event, so the PIN dialog can tell the user
 * what they are authorising instead of asking for a PIN out of the blue.
 */
export interface SendPinPromptContext {
    kind: 'send';
    amount_micro_minotari: number;
    destination: string;
    /** Payment id that will be sent: the address's embedded id when it has one. */
    payment_id?: string | null;
    /** The address replaced the typed message with its own payment id. */
    payment_id_overridden?: boolean;
    origin: TransactionOrigin;
    fee_micro_minotari?: number | null;
}

/** What an L1 send will carry. `payment_id` is the address's embedded id when it has one. */
export interface EffectiveL1PaymentId {
    payment_id: string | null;
    payment_id_overridden: boolean;
}

/** The wallet details were missing from the config and are being rebuilt from the stored seed. */
export interface RestoreWalletDetailsPinPromptContext {
    kind: 'restore_wallet_details';
}

/** The stored seed is PIN-protected although the settings say no PIN is set. */
export interface SeedNeedsPinPromptContext {
    kind: 'seed_needs_pin';
}

/** One-time startup ask: the stored Monero seed needs the PIN to move to the current encryption. */
export interface SecurityUpgradePinPromptContext {
    kind: 'security_upgrade';
}

/** Unlocking (or first enabling) the L2 wallet, revealing, importing or resetting its seed. */
export interface L2SeedPinPromptContext {
    kind: 'l2_unlock' | 'l2_seed_export' | 'l2_seed_import' | 'l2_seed_reset';
}

/** Burning L1 funds to be claimed on L2 by `claim_public_key`. */
export interface BurnPinPromptContext {
    kind: 'burn';
    amount_micro_minotari: number;
    claim_public_key: string;
    payment_id?: string | null;
}

export type L2TransferVisibility = 'private' | 'public';

/** Sending XTR (micro units) on L2 from `account` to the Ootle address `destination`. */
export interface L2SendPinPromptContext {
    kind: 'l2_send';
    amount_micro_minotari: number;
    destination: string;
    account: string;
    pay_ref: string | null;
    /** Who asked for the send: the in-app UI or the bridge tapplet. */
    origin: 'app' | 'tapplet';
    visibility?: L2TransferVisibility;
    fee_micro_minotari: number | null;
}

/** Which way a conversion moves an L2 account's own TARI: revealed to confidential, or back. */
export type L2Conversion = 'shield' | 'unshield';

/**
 * Moving TARI (micro units) of `account`'s own funds between its revealed and confidential
 * balances. `address` is the account's own Ootle address. The fee comes out of the side being
 * converted.
 */
export interface L2ConvertPinPromptContext {
    kind: 'l2_shield' | 'l2_unshield';
    amount_micro_minotari: number;
    account: string;
    address: string;
    fee_micro_minotari: number | null;
}

/** Claiming an L1 burn of `amount_micro_minotari` on L2. `commitment` (hex) identifies the burn. */
export interface L2ClaimPinPromptContext {
    kind: 'l2_claim';
    amount_micro_minotari: number;
    commitment: string;
    fee_micro_minotari: number | null;
}

/** Abandoning stalled send or burn `tx_id`, which hands its inputs back. */
export interface AbandonPinPromptContext {
    kind: 'abandon';
    amount_micro_minotari: number;
    tx_id: string;
    /** The user accepted that it has no change output to recognise it by. */
    accept_unreconcilable: boolean;
    is_burn: boolean;
}

export type PinPromptContext =
    | SendPinPromptContext
    | AbandonPinPromptContext
    | BurnPinPromptContext
    | L2SendPinPromptContext
    | L2ClaimPinPromptContext
    | L2ConvertPinPromptContext
    | RestoreWalletDetailsPinPromptContext
    | SeedNeedsPinPromptContext
    | SecurityUpgradePinPromptContext
    | L2SeedPinPromptContext;

/** Payload of `CreatePin` and `EnterPin`. `id` goes back in the `pin-dialog-response`. */
export interface PinPromptPayload {
    id: number;
    context?: PinPromptContext | null;
}

export type SpendKind = 'send' | 'burn' | 'l2_send' | 'l2_claim' | 'l2_shield' | 'l2_unshield' | 'abandon';

/** XTR in micro units. Revealed sits in the account vault, confidential in stealth UTXOs. */
export interface L2Balance {
    revealed: number;
    confidential: number;
    /** revealed + confidential as a decimal string, exact past 2^53. */
    total: string;
}

/** A settled XTR movement on an L2 account. `amount` is signed micro XTR. */
export interface L2BalanceChange {
    id: number;
    transaction_id: string | null;
    amount: number;
    source: 'transaction' | 'scan' | 'recovery';
    timestamp: number;
}

/** A transaction this wallet submitted on L2, with its current status. */
export interface L2Transaction {
    id: string;
    status: string;
    fee: number | null;
    invalid_reason: string | null;
    timestamp: number;
}

export interface L2Account {
    name: string | null;
    address: string;
    component_address: string;
    /** Owner public key, hex. The key an L1 burn is claimed with. */
    public_key: string;
    is_default: boolean;
    balance: L2Balance;
    history: L2BalanceChange[];
    transactions: L2Transaction[];
}

/** A burn to L2 from this wallet. `amount` is micro XTM burned; `proof_file` is set once the proof is written. */
export interface L2Burn {
    commitment: string;
    claim_public_key: string;
    amount: number;
    proof_file: string | null;
    /** 'abandoned': the user abandoned it while pending; it may still be mined. */
    status: 'pending' | 'abandoned' | 'claimable' | 'claimed' | 'foreign';
    /** The L1 height the burn was mined at, null when the L1 wallet doesn't know it. */
    mined_height: number | null;
    /** Unix seconds, when the burn was made. */
    timestamp: number;
}

/** How a submitted claim of the burn with `commitment` (hex), a send or a conversion ended on L2. */
export interface L2ClaimResult {
    kind: 'claim' | 'send' | L2Conversion;
    /** Null for anything but a claim. */
    commitment: string | null;
    accepted: boolean;
    reason: string | null;
    not_yet_claimable: boolean;
}

export interface L2WalletState {
    enabled: boolean;
    /** Enabled, but the store stays shut until the user enters their PIN. */
    locked: boolean;
    accounts: L2Account[];
    seed_source: 'l1' | 'imported';
}

/** Micro XTR amounts. Block counts and times are L1. */
export interface L2NetworkStats {
    epoch: number;
    block_height: number;
    epoch_length: number;
    blocks_into_epoch: number;
    block_target_secs: number;
    tx_count: number;
    fee_volume: number;
    burned: number;
}
