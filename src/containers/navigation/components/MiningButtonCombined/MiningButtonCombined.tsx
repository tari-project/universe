import { useCallback } from 'react';
import { ButtonWrapper } from './styles.ts';
import { AnimatePresence } from 'motion/react';
import LoadingButton from './LoadingButton/LoadingButton.tsx';
import { useMiningStore } from '@app/store/useMiningStore.ts';
import { useMiningMetricsStore } from '@app/store/useMiningMetricsStore.ts';
import { useSetupStore } from '@app/store/useSetupStore.ts';
import { useConfigMiningStore } from '@app/store/useAppConfigStore.ts';
import { startMining } from '@app/store/actions/miningStoreActions.ts';
import MiningButton from './MiningButton/MiningButton.tsx';
import PlayIcon from './icons/PlayIcon.tsx';
import { setupStoreSelectors } from '@app/store/selectors/setupStoreSelectors.ts';

import MiningButtonPause from './MiningButton/components/pause/MiningButtonPause.tsx';
import useResumeCountdown from '@app/containers/navigation/components/MiningButtonCombined/useResumeCountdown.ts';
import ModeController from '@app/containers/navigation/components/MiningButtonCombined/MiningButton/components/ModeController.tsx';

export default function MiningButtonCombined() {
    const gpuMiningModuleInitialized = useSetupStore(setupStoreSelectors.isGpuMiningModuleInitialized);
    const cpuMiningModuleInitialized = useSetupStore(setupStoreSelectors.isCpuMiningModuleInitialized);
    const isMiningControlsEnabled = useMiningStore((s) => s.miningControlsEnabled);
    const changingModes = useMiningStore((s) => s.isChangingMode);
    const isMiningInitiated = useMiningStore((s) => s.isCpuMiningInitiated || s.isGpuMiningInitiated);
    const isCPUMining = useMiningMetricsStore((s) => s.cpu_mining_status.is_mining);
    const isGPUMining = useMiningMetricsStore((s) => s.gpu_mining_status.is_mining);
    const isMining = isCPUMining || isGPUMining;
    const isCpuMiningEnabled = useConfigMiningStore((s) => s.cpu_mining_enabled);
    const isGpuMiningEnabled = useConfigMiningStore((s) => s.gpu_mining_enabled);
    const isMiningEnabled = isCpuMiningEnabled || isGpuMiningEnabled;
    const isMiningLoading = (isMining && !isMiningInitiated) || (isMiningInitiated && !isMining);
    const isMiningUnlocked = gpuMiningModuleInitialized || cpuMiningModuleInitialized;
    const isMiningButtonDisabled =
        isMiningLoading || !isMiningControlsEnabled || !isMiningEnabled || !isMiningUnlocked || changingModes;

    const resumeTime = useResumeCountdown();

    const handleStartMining = useCallback(async () => {
        // The start button stays clickable while it fades out with its last props, so a double click would start twice.
        const { isCpuMiningInitiated, isGpuMiningInitiated } = useMiningStore.getState();
        if (isCpuMiningInitiated || isGpuMiningInitiated) return;
        await startMining();
    }, []);

    const controller = <ModeController />;

    return (
        <ButtonWrapper>
            <AnimatePresence mode="popLayout">
                {isMiningLoading ? (
                    <LoadingButton key="loader" />
                ) : isMining ? (
                    <MiningButtonPause key="pause" isMining={isMining} isMiningButtonDisabled={isMiningButtonDisabled}>
                        {controller}
                    </MiningButtonPause>
                ) : (
                    <MiningButton
                        key="start"
                        buttonText={resumeTime.displayString ? 'resume' : 'start'}
                        onClick={handleStartMining}
                        disabled={isMiningButtonDisabled}
                        icon={<PlayIcon />}
                        isMining={isMining}
                        resumeTime={resumeTime}
                    >
                        {controller}
                    </MiningButton>
                )}
            </AnimatePresence>
        </ButtonWrapper>
    );
}
