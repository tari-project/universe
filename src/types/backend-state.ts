import {
    BackgroundNodeSyncUpdatePayload,
    ConnectionStatusPayload,
    CriticalProblemPayload,
    L2WalletState,
    L2NetworkStats,
    L2ClaimResult,
    DetectedDevicesPayload,
    GpuMiner,
    GpuMinerType,
    MinerControlsState,
    NodeTypeUpdatePayload,
    OrphanedWalletRecoveryPayload,
    PinPromptPayload,
    ProgressTrackerUpdatePayload,
    SetupPhase,
    ShowReleaseNotesPayload,
    TariAddressUpdatePayload,
    WalletScanningProgressUpdatePayload,
    TransactionOrigin,
    WalletUIMode,
} from './events-payloads.ts';
import {
    AccountBalance,
    BaseNodeStatus,
    CpuMinerStatus,
    DisplayedTransaction,
    GpuMinerStatus,
    NetworkStatus,
    PoolStats,
    SystemDependency,
} from './app-status.ts';
import { ConfigMcp, ConfigMining, ConfigPools, ConfigUI, ConfigWallet, GpuDeviceSettings } from './configs.ts';
import { DisabledPhasesPayload } from '@app/store/actions/setupStoreActions.ts';
import { AppModuleState } from '@app/store/types/setup.ts';
import { ConfigCore } from '@app/types/config/core.ts';
import type { McpServerError } from '@app/store/useMcpStore.ts';

export const BACKEND_STATE_UPDATE = 'backend_state_update';
export type BackendStateUpdateEvent =
    | {
          event_type: 'UpdateAppModuleStatus';
          payload: AppModuleState;
      }
    | {
          event_type: 'UpdateTorEntryGuards';
          payload: string[];
      }
    | {
          event_type: 'TorFallback';
          payload: string;
      }
    | {
          event_type: 'SetupProgressUpdate';
          payload: ProgressTrackerUpdatePayload;
      }
    | {
          event_type: 'BaseNodeUpdate';
          payload: BaseNodeStatus;
      }
    | {
          event_type: 'WalletBalanceUpdate';
          payload: AccountBalance;
      }
    | {
          event_type: 'CpuMiningUpdate';
          payload: CpuMinerStatus;
      }
    | {
          event_type: 'GpuMiningUpdate';
          payload: GpuMinerStatus;
      }
    | {
          event_type: 'NewBlockHeight';
          payload: { block_height: number };
      }
    | {
          event_type: 'CloseSplashscreen';
          payload: undefined;
      }
    | {
          event_type: 'DetectedDevices';
          payload: DetectedDevicesPayload;
      }
    | {
          event_type: 'CriticalProblem';
          payload: CriticalProblemPayload;
      }
    | {
          event_type: 'OrphanedWalletRecovery';
          payload: OrphanedWalletRecoveryPayload;
      }
    | {
          event_type: 'SystemDependenciesLoaded';
          payload: SystemDependency[];
      }
    | {
          event_type: 'StuckOnOrphanChain';
          payload: boolean;
      }
    | {
          event_type: 'ShowReleaseNotes';
          payload: ShowReleaseNotesPayload;
      }
    | {
          event_type: 'NetworkStatus';
          payload: NetworkStatus;
      }
    | {
          event_type: 'InitialSetupFinished';
          payload: undefined;
      }
    | {
          event_type: 'NodeTypeUpdate';
          payload: NodeTypeUpdatePayload;
      }
    | {
          event_type: 'ConfigCoreLoaded';
          payload: ConfigCore;
      }
    | {
          event_type: 'ConfigUILoaded';
          payload: ConfigUI;
      }
    | {
          event_type: 'ConfigWalletLoaded';
          payload: ConfigWallet;
      }
    | {
          event_type: 'ConfigMiningLoaded';
          payload: ConfigMining;
      }
    | {
          event_type: 'ConfigPoolsLoaded';
          payload: ConfigPools;
      }
    | {
          event_type: 'RestartingPhases';
          payload: SetupPhase[];
      }
    | {
          event_type: 'AskForRestart';
          payload: undefined;
      }
    | {
          event_type: 'BackgroundNodeSyncUpdate';
          payload: BackgroundNodeSyncUpdatePayload;
      }
    | {
          event_type: 'WalletScanningProgressUpdate';
          payload: WalletScanningProgressUpdatePayload;
      }
    | {
          event_type: 'ConnectionStatus';
          payload: ConnectionStatusPayload;
      }
    | {
          event_type: 'CpuPoolsStatsUpdate';
          payload: Record<string, PoolStats>;
      }
    | {
          event_type: 'GpuPoolsStatsUpdate';
          payload: Record<string, PoolStats>;
      }
    | {
          event_type: 'ExchangeIdChanged';
          payload: string;
      }
    | {
          event_type: 'DisabledPhases';
          payload: DisabledPhasesPayload;
      }
    | {
          event_type: 'ShouldShowExchangeMinerModal';
          payload: undefined;
      }
    | {
          event_type: 'SelectedTariAddressChanged';
          payload: TariAddressUpdatePayload;
      }
    | {
          event_type: 'WalletUIModeChanged';
          payload: WalletUIMode;
      }
    | {
          event_type: 'ShowKeyringDialog';
          payload: undefined;
      }
    | {
          event_type: 'CreatePin';
          payload: PinPromptPayload;
      }
    | {
          event_type: 'EnterPin';
          payload: PinPromptPayload;
      }
    | {
          event_type: 'ClosePinDialog';
          payload: number;
      }
    | {
          event_type: 'PinCreated';
          payload: number;
      }
    | {
          event_type: 'UpdateGpuDevicesSettings';
          payload: Record<number, GpuDeviceSettings>;
      }
    | {
          event_type: 'PinLocked';
          payload: boolean;
      }
    | {
          event_type: 'SeedBackedUp';
          payload: boolean;
      }
    | {
          event_type: 'UpdateSelectedMiner';
          payload: GpuMinerType;
      }
    | {
          event_type: 'AvailableMiners';
          payload: Record<GpuMinerType, GpuMiner>;
      }
    | {
          event_type: 'UpdateCpuMinerControlsState';
          payload: MinerControlsState;
      }
    | {
          event_type: 'UpdateGpuMinerControlsState';
          payload: MinerControlsState;
      }
    | {
          event_type: 'OpenSettings';
          payload: undefined;
      }
    | {
          event_type: 'SystrayAppShutdownRequested';
          payload: undefined;
      }
    | {
          event_type: 'ShowEcoAlert';
          payload: undefined;
      }
    | {
          event_type: 'FeedbackSurveyRequested';
          payload: undefined;
      }
    | {
          event_type: 'ShutdownModeSelectionRequested';
          payload: undefined;
      }
    | {
          event_type: 'ShuttingDown';
          payload: undefined;
      }
    | {
          event_type: 'WalletTransactionsFound';
          payload: DisplayedTransaction[];
      }
    | {
          event_type: 'WalletTransactionsCleared';
          payload: undefined;
      }
    | {
          event_type: 'WalletTransactionUpdated';
          payload: DisplayedTransaction;
      }
    | {
          event_type: 'L2WalletStateUpdate';
          payload: L2WalletState;
      }
    | {
          event_type: 'L2NetworkStats';
          payload: L2NetworkStats;
      }
    | {
          event_type: 'L2ClaimResult';
          payload: L2ClaimResult;
      }
    | {
          event_type: 'SetShowBatteryAlert';
          payload: boolean;
      }
    | {
          event_type: 'ConfigMcpLoaded';
          payload: ConfigMcp;
      }
    | {
          event_type: 'McpServerStatusUpdate';
          payload: { running: boolean; port?: number; error?: McpServerError | null };
      }
    | {
          event_type: 'McpTransactionConfirmation';
          payload: {
              request_id: string;
              destination: string;
              amount_micro_minotari: number;
              amount_display: string;
              origin?: TransactionOrigin;
              payment_id?: string | null;
              payment_id_overridden?: boolean;
              accept_unreconcilable?: boolean;
              is_burn?: boolean;
          };
      }
    | {
          event_type: 'McpTransactionResult';
          payload: {
              request_id: string;
              success: boolean;
              error?: string;
          };
      }
    | {
          event_type: 'McpAuditEntry';
          payload: {
              timestamp: string;
              tool_name: string;
              tier: string;
              status: 'Started' | 'Success' | 'Error' | 'Denied' | 'RateLimited';
              duration_ms?: number;
              client_info?: string;
              details?: string;
          };
      };
