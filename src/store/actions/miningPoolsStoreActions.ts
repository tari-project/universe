import { PoolStats } from '@app/types/app-status';
import { PoolType, RewardValues, useMiningPoolsStore } from '../useMiningPoolsStore';
import { deepEqual } from '@app/utils/objectDeepEqual.ts';
import i18n from 'i18next';
import { formatValue } from '@app/utils';
import { useConfigPoolsStore } from '../useAppConfigStore';
import { useMiningMetricsStore } from '@app/store';

// Truncate in micro-XTM before scaling so 1.15 XTM doesn't floor to 1.14.
const floorXtm = (amount: number) => Math.floor(amount / 100) / 10_000;
const lastFormat: Partial<Record<PoolType, { language: string; unpaid: number; text: string }>> = {};

function formatUnpaid(type: PoolType, unpaid: number) {
    const cached = lastFormat[type];
    if (cached && cached.language === i18n.language && cached.unpaid === unpaid) return cached.text;

    const rounded = Math.floor(unpaid / 10_000) / 100;
    const text = floorXtm(unpaid) ? formatValue(rounded, { minimumFractionDigits: rounded > 0 ? 1 : 0 }) : '0';
    lastFormat[type] = { language: i18n.language, unpaid, text };
    return text;
}

function parseValues(type: PoolType, stats: PoolStats, currentStats?: PoolStats, currentRewards?: RewardValues) {
    const unpaidFMT = formatUnpaid(type, stats.unpaid);
    let rewardValue = currentRewards?.rewardValue;
    if (!currentStats || stats.unpaid !== currentStats.unpaid) {
        const { cpu_mining_status, gpu_mining_status } = useMiningMetricsStore.getState();
        const canAnimate = rewardValue !== null && (cpu_mining_status.is_mining || gpu_mining_status.is_mining);
        const diff = stats.unpaid ? stats.unpaid - (currentStats?.unpaid || 0) : 0;
        rewardValue = canAnimate ? floorXtm(diff) : 0;
    }

    return {
        stats: currentStats && deepEqual(currentStats, stats) ? currentStats : stats,
        rewards:
            currentRewards?.rewardValue === rewardValue && currentRewards?.unpaidFMT === unpaidFMT
                ? currentRewards
                : { ...currentRewards, rewardValue, unpaidFMT },
    };
}

export const clearCurrentSuccessValue = (type: PoolType) => {
    if (type === 'GPU') {
        useMiningPoolsStore.setState((c) =>
            c.gpuRewards?.rewardValue === 0 ? c : { ...c, gpuRewards: { ...c.gpuRewards, rewardValue: 0 } }
        );
    }
    if (type === 'CPU') {
        useMiningPoolsStore.setState((c) =>
            c.cpuRewards?.rewardValue === 0 ? c : { ...c, cpuRewards: { ...c.cpuRewards, rewardValue: 0 } }
        );
    }
};

export const setCpuPoolStats = (cpuPoolStats: Record<string, PoolStats>) => {
    const currentSelectedPool = useConfigPoolsStore.getState().current_cpu_pool;

    if (!currentSelectedPool) return;
    if (!cpuPoolStats[currentSelectedPool]) return;

    useMiningPoolsStore.setState((c) => {
        const { stats, rewards } = parseValues('CPU', cpuPoolStats[currentSelectedPool], c.cpuPoolStats, c.cpuRewards);
        if (stats === c.cpuPoolStats && rewards === c.cpuRewards) return c;
        return { cpuPoolStats: stats, cpuRewards: rewards };
    });
};
export const setGpuPoolStats = (gpuPoolStats: Record<string, PoolStats>) => {
    const currentSelectedPool = useConfigPoolsStore.getState().current_gpu_pool;
    if (!currentSelectedPool) return;
    if (!gpuPoolStats[currentSelectedPool]) return;

    useMiningPoolsStore.setState((c) => {
        const { stats, rewards } = parseValues('GPU', gpuPoolStats[currentSelectedPool], c.gpuPoolStats, c.gpuRewards);
        if (stats === c.gpuPoolStats && rewards === c.gpuRewards) return c;
        return { gpuPoolStats: stats, gpuRewards: rewards };
    });
};
