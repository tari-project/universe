import { AppModule } from '@app/store/types/setup';
import { UserTransactionDTO } from '@tari-project/wxtm-bridge-backend-api';

export type TorBridgeType = 'obfs4' | 'snowflake' | 'meek' | 'custom';

export interface TorConfig {
    control_port: number;
    use_bridges: boolean;
    bridge_type: TorBridgeType;
    bridges: string[];
}

export enum SystemDependencyStatus {
    Installed = 'Installed',
    NotInstalled = 'NotInstalled',
    Unknown = 'Unknown',
}

interface Manufacturer {
    name: string;
    logo_url: string;
    url: string;
}

interface SystemDependencyUIInfo {
    display_name: string;
    display_description: string;
    manufacturer: Manufacturer;
}

export interface SystemDependency {
    id: string;
    status: SystemDependencyStatus;
    download_url: string;
    ui_info: SystemDependencyUIInfo;
    required_by_app_modules: AppModule[];
}

// TODO move this to transactions.ts
// ============================================================================
// DisplayedTransaction Types (from minotari_wallet)
// ============================================================================

export enum TransactionDirection {
    Incoming = 'incoming',
    Outgoing = 'outgoing',
}

export enum TransactionSource {
    Transfer = 'transfer',
    Coinbase = 'coinbase',
    OneSided = 'one_sided',
    Unknown = 'unknown',
}

export enum TransactionDisplayStatus {
    Pending = 'pending',
    Unconfirmed = 'unconfirmed',
    Confirmed = 'confirmed',
    Cancelled = 'cancelled',
    Reorganized = 'reorganized',
    Rejected = 'rejected',
    Locked = 'locked',
}

export enum OutputStatus {
    Unspent = 'Unspent',
    Locked = 'Locked',
    Spent = 'Spent',
    SpentUnconfirmed = 'SpentUnconfirmed',
    Unconfirmed = 'Unconfirmed',
    Rejected = 'Rejected',
}

/** Rust `FixedHash` is `#[serde(transparent)]` over `[u8; 32]`, so it arrives as a byte array. */
export type FixedHash = number[];

/** Rust `CoinBaseExtra` is a `MaxSizeBytes`, which serialises as a struct wrapping its bytes. */
export interface MaxSizeBytes {
    inner: number[];
}

export interface BlockchainInfo {
    block_height: number;
    timestamp: string;
    confirmations: number;
    block_hash: FixedHash;
}

export interface FeeInfo {
    amount: number;
}

export interface TransactionInput {
    output_hash: FixedHash;
    amount: number;
    matched_output_id: number;
    mined_in_block_hash: FixedHash;
}

export interface TransactionOutput {
    hash: FixedHash;
    amount: number;
    status: OutputStatus;
    mined_in_block_height: number;
    mined_in_block_hash: FixedHash;
    /** Rust `OutputType` derives `Serialize_repr`, so it arrives as its `u8` discriminant. */
    output_type: number;
    is_change: boolean;
}

export interface TransactionDetails {
    account_id: number;
    total_credit: number;
    total_debit: number;
    inputs: TransactionInput[];
    outputs: TransactionOutput[];
    output_type: number | null;
    coinbase_extra: MaxSizeBytes | null;
    memo_hex: string | null;
    sent_output_hashes: FixedHash[];
    /** Hex encoded by a serde helper on the Rust side, unlike every other hash here. */
    sent_payrefs: string[];
}

/** A send or burn the network keeps refusing, which the user may abandon. */
export interface StalledTransaction {
    /** A string: a u64 doesn't always fit a JavaScript number. */
    tx_id: string;
    amount: number;
    /** Hex commitment when it is a burn: burns are listed by it, not by transaction id. */
    burn_commitment: string | null;
}

export interface DisplayedTransaction {
    id: number;
    direction: TransactionDirection;
    source: TransactionSource;
    status: TransactionDisplayStatus;
    amount: number;
    message: string | null;
    counterparty: string | null;
    blockchain: BlockchainInfo;
    fee: FeeInfo | null;
    details: TransactionDetails;
    lock_height: number;
    /** Attached by the frontend in `solveBridgeTransactionDetails`; not part of the wire format. */
    bridge_transaction_details?: {
        status: UserTransactionDTO.status;
        transactionHash?: string;
        amountAfterFee?: string;
    };
}

export interface GpuDevice {
    name: string;
    device_id: number;
    vendor: string;
    /** Memory reported by the miner, in MB. `null` when it could not be determined. */
    memory_mb: number | null;
    /** Whether lolMiner will mine on this device. `null` when it has not been established. */
    is_mineable: boolean | null;
    /** Why lolMiner refuses this device, in its own words. */
    unsupported_reason: string | null;
}

export interface CpuMinerStatus {
    is_mining: boolean;
    hash_rate: number;
    estimated_earnings: number;
    connection: CpuMinerConnectionStatus;
}

export interface PoolStats {
    accepted_shares: number;
    unpaid: number;
    balance: number;
    min_payout: number;
}

interface CpuMinerConnectionStatus {
    is_connected: boolean;
}

export interface GpuMinerStatus {
    is_mining: boolean;
    hash_rate: number;
    estimated_earnings: number;
    is_available: boolean;
}

export interface BaseNodeStatus {
    sha_network_hashrate: number;
    monero_randomx_network_hashrate: number;
    tari_randomx_network_hashrate: number;
    block_reward: number;
    block_height: number;
    block_time: number;
    is_synced: boolean;
    num_connections: number;
    readiness_status: string;
}

export interface AccountBalance {
    total: number;
    available: number;
    locked: number;
    unconfirmed: number;
    total_credits?: number;
    total_debits?: number;
    max_height?: number;
    max_date?: string;
}

interface ApplicationsInformation {
    version: string;
    port?: number;
}

export interface ApplicationsVersions {
    tari_universe: ApplicationsInformation;
    xmrig: ApplicationsInformation;
    minotari_node: ApplicationsInformation;
    mm_proxy: ApplicationsInformation;
    lolminer: ApplicationsInformation;
    tariminer: ApplicationsInformation;
    bridge: ApplicationsInformation;
}

export interface NetworkStatus {
    download_speed: number;
    upload_speed: number;
    latency: number;
    is_too_low: boolean;
}

export type BridgeEnvs = string[];

export interface TariAddressVariants {
    emoji_string: string;
    base58: string;
    hex: string;
}
