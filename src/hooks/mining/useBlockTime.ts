import { fmtTimeUnit } from '@app/utils/formatters';
import { useSyncExternalStore } from 'react';
import calculateTimeSince from '@app/utils/calculateTimeSince.ts';
import { useBlockTip } from '@app/hooks/mining/useBlockTip.ts';

let now = Date.now();
let timer: ReturnType<typeof setInterval>;
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
    listeners.add(listener);
    if (listeners.size === 1) {
        now = Date.now();
        timer = setInterval(() => {
            now = Date.now();
            listeners.forEach((notify) => notify());
        }, 1000);
    }
    return () => {
        listeners.delete(listener);
        if (!listeners.size) clearInterval(timer);
    };
}
const getSnapshot = () => now;

export default function useBlockTime() {
    const { data } = useBlockTip();
    const currentTime = useSyncExternalStore(subscribe, getSnapshot);
    const tip = Number(data?.timestamp);
    const timestamp = tip > 0 && tip <= currentTime / 1000 ? tip : currentTime / 1000;
    const seconds = Math.max(0, Math.floor((currentTime - timestamp * 1000) / 1000));
    const currentTimeShort = `${fmtTimeUnit(Math.floor(seconds / 60))}:${fmtTimeUnit(seconds % 60)}`;
    const currentTimeParts = calculateTimeSince(timestamp, currentTime);
    return { currentTimeParts, currentTimeShort };
}
