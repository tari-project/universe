import { describe, it, expect, beforeEach, vi } from 'vitest';
import i18n from 'i18next';

const mockInvoke = vi.fn().mockResolvedValue(undefined);

vi.mock('@tauri-apps/api/core', () => ({
    invoke: (...args: unknown[]) => mockInvoke(...args),
}));

vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () => ({
        isMinimized: vi.fn().mockResolvedValue(false),
    }),
}));

vi.mock('@tari-project/tari-tower', () => ({
    setAnimationState: vi.fn(),
}));

import { setCpuMiningStatus, setGpuDevices, setGpuMiningStatus } from './miningMetricsStoreActions';
import { setCpuPoolStats, setGpuPoolStats } from './miningPoolsStoreActions';
import { handleBaseNodeStatusUpdate } from './nodeStoreActions';
import { mergeTransactions } from './helpers';
import { useMiningMetricsStore } from '../useMiningMetricsStore';
import { useMiningPoolsStore } from '../useMiningPoolsStore';
import { useConfigPoolsStore } from '../useAppConfigStore';
import { CpuPools, GpuPools } from '@app/types/configs';
import { useNodeStore } from '../useNodeStore';
import { updateWalletScanningProgress, useWalletStore } from '../useWalletStore';
import setupLogger from '@app/utils/shared-logger';
import type { BaseNodeStatus, DisplayedTransaction, PoolStats } from '@app/types/app-status';

describe('store equality and render cost fixes (#3373)', () => {
    beforeEach(() => {
        vi.clearAllMocks();
        useMiningMetricsStore.setState({
            gpu_devices: [],
            gpu_mining_status: {
                is_mining: false,
                hash_rate: 0,
                estimated_earnings: 0,
                is_available: true,
            },
            cpu_mining_status: {
                is_mining: false,
                hash_rate: 0,
                estimated_earnings: 0,
                connection: { is_connected: false },
            },
        });
    });

    it('preserves store references in miningMetricsStoreActions when payload is unchanged', () => {
        const prevCpu = useMiningMetricsStore.getState().cpu_mining_status;
        setCpuMiningStatus({
            is_mining: false,
            hash_rate: 0,
            estimated_earnings: 0,
            connection: { is_connected: false },
        });
        expect(useMiningMetricsStore.getState().cpu_mining_status).toBe(prevCpu);

        const prevGpu = useMiningMetricsStore.getState().gpu_mining_status;
        setGpuMiningStatus({
            is_mining: false,
            hash_rate: 0,
            estimated_earnings: 0,
            is_available: true,
        });
        expect(useMiningMetricsStore.getState().gpu_mining_status).toBe(prevGpu);

        const prevDevices = useMiningMetricsStore.getState().gpu_devices;
        setGpuDevices([]);
        expect(useMiningMetricsStore.getState().gpu_devices).toBe(prevDevices);
    });

    it('does not rebuild cpuRewards or gpuRewards when pool stats are unchanged and rewardValue is 0', () => {
        const stats: PoolStats = {
            accepted_shares: 10,
            unpaid: 500_000,
            balance: 100_000,
            min_payout: 2_000_000,
        };
        useConfigPoolsStore.setState({
            current_cpu_pool: CpuPools.LuckyPoolRandomX,
            current_gpu_pool: GpuPools.LuckyPoolC29,
        });

        setCpuPoolStats({ [CpuPools.LuckyPoolRandomX]: stats });
        const firstCpuState = useMiningPoolsStore.getState();
        const firstCpuRewards = firstCpuState.cpuRewards;

        setCpuPoolStats({ [CpuPools.LuckyPoolRandomX]: { ...stats } });
        expect(useMiningPoolsStore.getState()).toBe(firstCpuState);
        expect(useMiningPoolsStore.getState().cpuRewards).toBe(firstCpuRewards);

        setGpuPoolStats({ [GpuPools.LuckyPoolC29]: stats });
        const firstGpuState = useMiningPoolsStore.getState();
        const firstGpuRewards = firstGpuState.gpuRewards;

        setGpuPoolStats({ [GpuPools.LuckyPoolC29]: { ...stats } });
        expect(useMiningPoolsStore.getState()).toBe(firstGpuState);
        expect(useMiningPoolsStore.getState().gpuRewards).toBe(firstGpuRewards);
    });

    it.each(['CPU', 'GPU'] as const)(
        'test_%s_unrelated_and_identical_stats_preserve_zero_and_nonzero_rewards',
        (type) => {
            useConfigPoolsStore.setState({
                current_cpu_pool: CpuPools.LuckyPoolRandomX,
                current_gpu_pool: GpuPools.LuckyPoolC29,
            });
            useMiningPoolsStore.setState(useMiningPoolsStore.getInitialState());
            const stats: PoolStats = { accepted_shares: 10, unpaid: 500_000, balance: 100_000, min_payout: 2_000_000 };
            const update = (value: PoolStats) =>
                type === 'CPU'
                    ? setCpuPoolStats({ [CpuPools.LuckyPoolRandomX]: value })
                    : setGpuPoolStats({ [GpuPools.LuckyPoolC29]: value });
            const rewards = () =>
                type === 'CPU' ? useMiningPoolsStore.getState().cpuRewards : useMiningPoolsStore.getState().gpuRewards;
            update(stats);
            const initial = rewards();
            expect(initial).toEqual({ rewardValue: 0, unpaidFMT: '0.5' });
            update({ ...stats, accepted_shares: 11, balance: 200_000 });
            expect(rewards()).toBe(initial);

            useMiningMetricsStore.setState((s) => ({ cpu_mining_status: { ...s.cpu_mining_status, is_mining: true } }));
            update({ ...stats, unpaid: 750_000 });
            expect(rewards()).toEqual({ rewardValue: 0.25, unpaidFMT: '0.75' });
            const before = rewards();
            update({ ...stats, unpaid: 750_000, accepted_shares: 11 });
            expect(rewards()).toBe(before);
            update({ ...stats, unpaid: 750_000, accepted_shares: 11 });
            expect(rewards()).toBe(before);
            update({ ...stats, unpaid: 1_150_000 });
            expect(rewards()).toEqual({ rewardValue: 0.4, unpaidFMT: '1.15' });
        }
    );

    it('refreshes unchanged unpaid amounts when the display language changes', () => {
        const language = i18n.language;
        const pool = CpuPools.LuckyPoolRandomX;
        const stats = { accepted_shares: 10, unpaid: 750_000, balance: 0, min_payout: 2_000_000 };
        useConfigPoolsStore.setState({ current_cpu_pool: pool });
        try {
            i18n.language = 'en';
            setCpuPoolStats({ [pool]: stats });
            expect(useMiningPoolsStore.getState().cpuRewards?.unpaidFMT).toBe('0.75');
            i18n.language = 'de';
            setCpuPoolStats({ [pool]: stats });
            expect(useMiningPoolsStore.getState().cpuRewards?.unpaidFMT).toBe('0,75');
        } finally {
            i18n.language = language;
        }
    });

    it('test_empty_transaction_batch_does_not_inspect_current_transactions', () => {
        const current = [
            {
                get id(): number {
                    throw new Error('empty batch must not index transactions');
                },
            },
        ] as DisplayedTransaction[];
        expect(mergeTransactions(current, [], true)).toBe(current);
        expect(mergeTransactions(current, [], false)).toBe(current);
    });

    it('test_changed_batch_deduplicates_new_ids_and_orders_by_latest_timestamp', () => {
        const tx = (id: number, timestamp: string, amount = 100) =>
            ({ id, amount, blockchain: { timestamp } }) as DisplayedTransaction;
        const result = mergeTransactions(
            [tx(1, '2026-01-03')],
            [tx(2, '2026-01-02'), tx(3, '2026-01-03'), tx(2, '2026-01-04', 200)],
            true
        );
        expect(result.map(({ id }) => id)).toEqual([2, 3, 1]);
        expect(result[0].amount).toBe(200);
    });

    it('preserves base_node_status reference when handleBaseNodeStatusUpdate receives identical status', () => {
        const status: BaseNodeStatus = {
            sha_network_hashrate: 1000,
            monero_randomx_network_hashrate: 2000,
            tari_randomx_network_hashrate: 3000,
            block_reward: 5000,
            block_height: 100,
            block_time: 120,
            is_synced: true,
            num_connections: 4,
            readiness_status: 'Ready',
        };
        handleBaseNodeStatusUpdate(status);
        const firstState = useNodeStore.getState();

        handleBaseNodeStatusUpdate({ ...status });
        expect(useNodeStore.getState()).toBe(firstState);
        expect(useNodeStore.getState().base_node_status).toBe(firstState.base_node_status);
    });

    it('preserves wallet_scanning reference when updateWalletScanningProgress receives identical progress', () => {
        const progress = {
            scanned_height: 500,
            total_height: 500,
            progress: 100,
            is_initial_scan_complete: true,
        };
        updateWalletScanningProgress(progress);
        const firstScanning = useWalletStore.getState().wallet_scanning;

        updateWalletScanningProgress({ ...progress });
        expect(useWalletStore.getState().wallet_scanning).toBe(firstScanning);
    });

    it('skips re-sorting and preserves array reference in mergeTransactions when an update makes no change', () => {
        const txA = {
            id: 1,
            amount: 100,
            blockchain: { timestamp: '2026-01-02T00:00:00Z' },
        } as unknown as DisplayedTransaction;
        const txB = {
            id: 2,
            amount: 200,
            blockchain: { timestamp: '2026-01-01T00:00:00Z' },
        } as unknown as DisplayedTransaction;

        const current = [txA, txB];
        const unchanged = mergeTransactions(current, [{ ...txA }], false);
        expect(unchanged).toBe(current);

        const updatedAmount = mergeTransactions(current, [{ ...txA, amount: 150 }], false);
        expect(updatedAmount).not.toBe(current);
        expect(updatedAmount[0].amount).toBe(150);
        expect(updatedAmount[1]).toBe(txB);
    });

    it('serializes strings and objects compactly in shared-logger without multi-line indentation', () => {
        const origInfo = console.info;
        try {
            setupLogger();
            console.info('plain message', { a: 1, b: 2 });
            expect(mockInvoke).toHaveBeenCalledWith('log_web_message', {
                level: 'info',
                message: [expect.anything(), 'plain message', '{"a":1,"b":2}'],
            });
        } finally {
            console.info = origInfo;
        }
    });
});
