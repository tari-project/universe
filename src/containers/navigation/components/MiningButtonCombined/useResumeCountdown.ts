import { fmtTimeUnit } from '@app/utils/formatters';
import { useMiningStore } from '@app/store';
import { useEffect, useState } from 'react';

export default function useResumeCountdown() {
    const [fullTimeString, setFullTimeString] = useState<string | undefined>();
    const [displayString, setDisplayString] = useState<string | undefined>();

    const selectedResumeDuration = useMiningStore((s) => s.selectedResumeDuration);

    const timeStampMs = selectedResumeDuration?.timeStamp;
    const durationMs = (selectedResumeDuration?.durationHours || 0) * 60 * 60 * 1000;

    useEffect(() => {
        let timer: ReturnType<typeof setTimeout>;
        const handleCountdown = () => {
            const remaining = timeStampMs ? durationMs - Math.max(0, Date.now() - timeStampMs) : 0;
            if (remaining <= 0) {
                setFullTimeString(undefined);
                setDisplayString(undefined);
                return;
            }
            const fmt = (n: number) => fmtTimeUnit(Math.floor(n));
            const seconds = Math.ceil(remaining / 1000);
            const hrs = seconds / 3600;
            const mins = (seconds / 60) % 60;
            const s = seconds % 60;

            const renderHours = hrs >= 1;

            setDisplayString(renderHours ? `${fmt(hrs)}:${fmt(mins)}` : `${fmt(mins)}:${fmt(s)}`);

            const hrStr = renderHours ? `${Math.floor(hrs)} hour${hrs >= 2 ? 's' : ''} ` : '';
            const mStr = mins >= 1 ? `${fmt(mins)} minute${mins >= 2 ? 's' : ''} ` : '';
            const sStr = !renderHours && s >= 1 ? `${fmt(s)} second${s === 1 ? '' : 's'}` : '';
            setFullTimeString(`Mining will auto-resume in ~${hrStr}${mStr}${sStr}`);
            const nextSecond = remaining - (seconds - 1) * 1000;
            timer = setTimeout(handleCountdown, renderHours ? Math.min(nextSecond + s * 1000, 45000) : nextSecond);
        };
        handleCountdown();
        return () => clearTimeout(timer);
    }, [durationMs, timeStampMs]);

    return { displayString, fullTimeString };
}
