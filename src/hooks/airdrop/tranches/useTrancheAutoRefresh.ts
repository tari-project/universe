import { useEffect, useEffectEvent, useCallback, useRef } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { useTranslation } from 'react-i18next';
import { useAirdropStore } from '@app/store';
import { openTrancheModal } from '@app/store/actions/airdropStoreActions';
import { handleTrancheRefresh } from '@app/hooks/airdrop/stateHelpers/useAirdropTokensRefresh';
import { KEY_TRANCHE_STATUS } from './useTrancheStatus';
import { addToast } from '@app/components/ToastStack/useToastStore';

interface AutomaticRefresh {
    startedAt: number;
}

interface TrancheAutoRefreshOptions {
    enabled?: boolean;
    notifyOnNewTranches?: boolean;
    onRefreshSuccess?: () => void;
    onRefreshError?: (error: Error) => void;
}

export function useTrancheAutoRefresh({
    enabled = true,
    notifyOnNewTranches = true,
    onRefreshSuccess,
    onRefreshError,
}: TrancheAutoRefreshOptions = {}) {
    const { t } = useTranslation('airdrop', { useSuspense: false });
    const queryClient = useQueryClient();
    const lastAvailableCountRef = useRef<number>(0);
    const autoRefreshInFlightRef = useRef<AutomaticRefresh | undefined>(undefined);
    const trancheStatus = useAirdropStore((state) => state.trancheStatus);
    const userId = useAirdropStore((state) => state.userDetails?.user?.id);

    const refresh = useCallback(
        async (automatic?: AutomaticRefresh) => {
            const superseded = () => automatic && autoRefreshInFlightRef.current !== automatic;
            try {
                if (!(await handleTrancheRefresh())) {
                    console.error('Failed to refresh tranche status');
                    return false;
                }
                if (superseded()) return false;
                await queryClient.invalidateQueries({ queryKey: [KEY_TRANCHE_STATUS] });
                if (superseded()) return false;
                const result = onRefreshSuccess?.();
                if (automatic) await result;
                return true;
            } catch (error) {
                if (superseded()) return false;
                const errorObj = error instanceof Error ? error : new Error('Unknown error in TrancheAutoRefresh');
                const result = onRefreshError?.(errorObj);
                if (automatic) await result;
                console.error('Tranche auto-refresh failed');
                return false;
            }
        },
        [queryClient, onRefreshSuccess, onRefreshError]
    );

    const refreshTranches = useCallback(() => refresh(), [refresh]);

    useEffect(() => {
        if (!trancheStatus || !notifyOnNewTranches) return;
        const currentAvailableCount = trancheStatus.availableCount;
        // If we have more available tranches than before, notify the user and auto-open modal
        if (lastAvailableCountRef.current > 0 && currentAvailableCount > lastAvailableCountRef.current) {
            const newTrancheCount = currentAvailableCount - lastAvailableCountRef.current;
            const plural = newTrancheCount === 1 ? 'tranche is' : 'tranches are';
            addToast({
                type: 'info',
                title: t('tranche.notifications.new-tranche-available'),
                text: t('tranche.notifications.new-tranches-available', { count: newTrancheCount, plural }),
                timeout: 8000,
            });
            // Auto-open modal when new tranches become available
            openTrancheModal();
        }

        // If this is the initial load and we have available tranches, auto-open modal
        if (lastAvailableCountRef.current === 0 && currentAvailableCount > 0) {
            openTrancheModal();
        }
        lastAvailableCountRef.current = currentAvailableCount;
    }, [notifyOnNewTranches, trancheStatus, t]);

    const refreshOnReturn = useEffectEvent(refresh);

    useEffect(() => {
        return () => {
            autoRefreshInFlightRef.current = undefined;
        };
    }, [userId]);

    // Coalesce focus and visibility events from the same return to the app.
    useEffect(() => {
        if (!enabled || !userId) return;

        let refreshTimer: ReturnType<typeof setTimeout> | undefined;
        const scheduleRefresh = () => {
            if (document.hidden || refreshTimer !== undefined) return;
            // A stalled request must not block later returns indefinitely. Allow a retry after 30 seconds.
            const inFlight = autoRefreshInFlightRef.current;
            if (inFlight && performance.now() - inFlight.startedAt < 30_000) return;
            refreshTimer = setTimeout(async () => {
                refreshTimer = undefined;
                if (document.hidden) return;
                const request = { startedAt: performance.now() };
                autoRefreshInFlightRef.current = request;
                try {
                    await refreshOnReturn(request);
                } catch {
                    console.error('Tranche auto-refresh failed');
                } finally {
                    if (autoRefreshInFlightRef.current === request) autoRefreshInFlightRef.current = undefined;
                }
            }, 100);
        };

        window.addEventListener('focus', scheduleRefresh);
        document.addEventListener('visibilitychange', scheduleRefresh);

        return () => {
            window.removeEventListener('focus', scheduleRefresh);
            document.removeEventListener('visibilitychange', scheduleRefresh);
            clearTimeout(refreshTimer);
        };
    }, [enabled, userId]);

    return { refreshTranches };
}
