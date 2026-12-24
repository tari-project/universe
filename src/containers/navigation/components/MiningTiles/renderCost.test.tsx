import { beforeEach, describe, expect, it, vi } from 'vitest';
import { act, render } from '@app/test/test-utils';
import { Profiler } from 'react';
import { useMiningPoolsStore } from '@app/store/useMiningPoolsStore';
import { useMiningStore } from '@app/store/useMiningStore';
import { MiningAlgorithm, GpuMinerType, type GpuMiner } from '@app/types/events-payloads';
import CPUTile from './CPU';
import GPUTile from './GPU';
import MinerTile from './Miner';

vi.mock('./Miner', () => ({
    default: vi.fn(() => null),
}));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () => ({ isMinimized: vi.fn().mockResolvedValue(false) }),
}));

describe('mining tile render cost', () => {
    beforeEach(() => {
        const stats = { accepted_shares: 1, balance: 0, unpaid: 500_000, min_payout: 2_000_000 };
        useMiningPoolsStore.setState({
            cpuPoolStats: stats,
            gpuPoolStats: stats,
            cpuRewards: { rewardValue: 0, unpaidFMT: '0.5' },
            gpuRewards: { rewardValue: 0, unpaidFMT: '0.5' },
        });
    });
    it.each(['CPU', 'GPU'] as const)('test_%s_unrelated_stats_do_not_commit_tile_render', (type) => {
        const commit = vi.fn();
        render(
            <Profiler id="tile" onRender={commit}>
                {type === 'CPU' ? <CPUTile /> : <GPUTile />}
            </Profiler>
        );
        commit.mockClear();
        act(() =>
            useMiningPoolsStore.setState((s) =>
                type === 'CPU'
                    ? { cpuPoolStats: { ...s.cpuPoolStats!, accepted_shares: 2 } }
                    : { gpuPoolStats: { ...s.gpuPoolStats!, balance: 100 } }
            )
        );
        expect(commit).not.toHaveBeenCalled();
    });
    it.each(['CPU', 'GPU'] as const)('test_%s_displayed_values_update', (type) => {
        render(type === 'CPU' ? <CPUTile /> : <GPUTile />);
        const stats = { accepted_shares: 1, balance: 0, unpaid: 750_000, min_payout: 3_000_000 };
        const rewards = { rewardValue: 0.25, unpaidFMT: '0.75' };
        act(() =>
            useMiningPoolsStore.setState(
                type === 'CPU'
                    ? { cpuPoolStats: stats, cpuRewards: rewards }
                    : { gpuPoolStats: stats, gpuRewards: rewards }
            )
        );
        const props = vi.mocked(MinerTile).mock.lastCall![0];
        expect(props.unpaid).toBe(750_000);
        expect(props.rewardThreshold).toBe(3_000_000);
        expect(props.progressDiff).toBe(0.25);
        expect(props.unpaidFMT).toBe('0.75');
    });
    it('test_gpu_miner_metadata_change_does_not_render_but_algorithm_change_does', () => {
        const selectedMiner = Object.values(GpuMinerType)[0];
        const miner = { supported_algorithms: [MiningAlgorithm.C29], name: 'first' } as unknown as GpuMiner;
        useMiningStore.setState({ selectedMiner, availableMiners: { [selectedMiner]: miner } });
        const commit = vi.fn();
        render(
            <Profiler id="tile" onRender={commit}>
                <GPUTile />
            </Profiler>
        );
        commit.mockClear();
        act(() =>
            useMiningStore.setState({ availableMiners: { [selectedMiner]: { ...miner, name: 'second' } as GpuMiner } })
        );
        expect(commit).not.toHaveBeenCalled();
        act(() =>
            useMiningStore.setState({
                availableMiners: { [selectedMiner]: { ...miner, supported_algorithms: [MiningAlgorithm.RandomX] } },
            })
        );
        expect(vi.mocked(MinerTile).mock.lastCall![0].algo).toBe(MiningAlgorithm.RandomX);
    });
});
