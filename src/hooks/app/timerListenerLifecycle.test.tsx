import React from 'react';
import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { renderHook, act } from '@testing-library/react';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';

vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () => ({
        isMinimized: vi.fn().mockResolvedValue(false),
    }),
}));

const mockListen = vi.fn();
const mockInvoke = vi.fn();

vi.mock('@tauri-apps/api/event', () => ({
    listen: (...args: unknown[]) => mockListen(...args),
}));

vi.mock('@tauri-apps/api/core', () => ({
    invoke: (...args: unknown[]) => mockInvoke(...args),
}));

const mockSetAnimationState = vi.fn();
const mockGetCurrentAnimationState = vi.fn(() => 'RUNNING');

vi.mock('@tari-project/tari-tower', () => ({
    setAnimationState: (...args: unknown[]) => mockSetAnimationState(...args),
    getCurrentAnimationState: () => mockGetCurrentAnimationState(),
    getTowerLogPrefix: (level: string) => `[tower:${level}]`,
}));

const mockHandleTrancheRefresh = vi.fn(async () => true);

vi.mock('@app/hooks/airdrop/stateHelpers/useAirdropTokensRefresh', () => ({
    handleTrancheRefresh: () => mockHandleTrancheRefresh(),
}));

const mockFetchFeatures = vi.fn(async () => undefined);
const mockFetchConfig = vi.fn(async () => undefined);
const mockFetchCommunityMessages = vi.fn(async () => undefined);
const mockFetchAllUserData = vi.fn(async () => undefined);
const mockFetchLatestXSpaceEvent = vi.fn(async () => undefined);

vi.mock('@app/store/actions/airdropStoreActions', async (importOriginal) => {
    const actual = await importOriginal<typeof import('@app/store/actions/airdropStoreActions')>();
    return {
        ...actual,
        fetchFeatures: () => mockFetchFeatures(),
        fetchConfig: () => mockFetchConfig(),
        fetchCommunityMessages: () => mockFetchCommunityMessages(),
        fetchAllUserData: () => mockFetchAllUserData(),
        fetchLatestXSpaceEvent: () => mockFetchLatestXSpaceEvent(),
    };
});

import useTauriEventsListener from '@app/hooks/app/useTauriEventsListener';
import { useUiMiningStateMachine } from '@app/hooks/mining/useMiningUiStateMachine';
import useEarningsRecap from '@app/hooks/mining/useEarningsRecap';
import { useAirdropPolling } from '@app/hooks/airdrop/stateHelpers/useAirdropPolling';
import { useAutomaticOtpClaim } from '@app/hooks/airdrop/claim/useAutomaticOtpClaim';
import { useTrancheAutoRefresh } from '@app/hooks/airdrop/tranches/useTrancheAutoRefresh';
import { useBlockchainVisualisationStore } from '@app/store/useBlockchainVisualisationStore';
import { useWalletStore } from '@app/store/useWalletStore';
import { useAirdropStore, useConfigUIStore, useUIStore } from '@app/store';
import { useMiningStore } from '@app/store/useMiningStore';
import { useMiningMetricsStore } from '@app/store/useMiningMetricsStore';

describe('timer and listener lifecycle fixes (#3373)', () => {
    beforeEach(() => {
        vi.useFakeTimers();
        vi.clearAllMocks();
        mockListen.mockImplementation(async () => vi.fn());
        mockInvoke.mockResolvedValue(undefined);
    });

    afterEach(() => {
        vi.useRealTimers();
    });

    it('cleans up BACKEND_STATE_UPDATE when unmounted while listen is pending and re-registers on remount', async () => {
        let resolveFirstListen!: (unlisten: () => void) => void;
        const firstUnlisten = vi.fn();
        const secondUnlisten = vi.fn();

        mockListen
            .mockImplementationOnce(
                () =>
                    new Promise<() => void>((resolve) => {
                        resolveFirstListen = resolve;
                    })
            )
            .mockResolvedValueOnce(secondUnlisten);

        const first = renderHook(() => useTauriEventsListener());
        first.unmount();

        const second = renderHook(() => useTauriEventsListener());
        expect(mockListen).toHaveBeenCalledTimes(2);

        await act(async () => {
            resolveFirstListen(firstUnlisten);
            await Promise.resolve();
        });

        // The first mount was unmounted before listen resolved, so its late unlisten is called immediately
        expect(firstUnlisten).toHaveBeenCalledTimes(1);
        expect(secondUnlisten).not.toHaveBeenCalled();

        second.unmount();
        expect(secondUnlisten).toHaveBeenCalledTimes(1);
    });

    it('cancels pending stop retry timers in useUiMiningStateMachine on start or unmount', () => {
        useConfigUIStore.setState({ visual_mode: true, visualModeToggleLoading: false });
        useUIStore.setState({ towerInitalized: true });
        useMiningStore.setState({ isCpuMiningInitiated: false, isGpuMiningInitiated: false, isChangingMode: false });
        useMiningMetricsStore.setState({
            cpu_mining_status: {
                is_mining: false,
                hash_rate: 0,
                estimated_earnings: 0,
                connection: { is_connected: false },
            },
            gpu_mining_status: { is_mining: false, hash_rate: 0, estimated_earnings: 0, is_available: true },
        });
        mockGetCurrentAnimationState.mockReturnValue('RUNNING');

        const { unmount } = renderHook(() => useUiMiningStateMachine());

        act(() => {
            vi.advanceTimersByTime(2500);
        });
        expect(mockSetAnimationState).toHaveBeenCalledWith('stop');
        const callsBeforeUnmount = mockSetAnimationState.mock.calls.length;

        unmount();
        act(() => {
            vi.advanceTimersByTime(5000);
        });
        expect(mockSetAnimationState).toHaveBeenCalledTimes(callsBeforeUnmount);
    });

    it('only registers tauri://focus in useEarningsRecap when recapIds exist and does not re-subscribe on wallet_transactions updates', async () => {
        useBlockchainVisualisationStore.setState({ recapIds: [] });
        const { rerender, unmount } = renderHook(() => useEarningsRecap());

        expect(mockListen).not.toHaveBeenCalled();

        act(() => {
            useBlockchainVisualisationStore.setState({ recapIds: [1] });
        });
        rerender();
        await act(async () => {
            await Promise.resolve();
        });

        expect(mockListen).toHaveBeenCalledTimes(1);

        act(() => {
            useWalletStore.setState({ wallet_transactions: [] });
        });
        rerender();
        expect(mockListen).toHaveBeenCalledTimes(1);

        unmount();
    });

    it('clears featureFlagTimeoutRef after firing in useAirdropPolling so subsequent intervals keep refreshing', async () => {
        useAirdropStore.setState({ features: [] });
        const { unmount } = renderHook(() => useAirdropPolling());

        // Initial immediate fetch
        expect(mockFetchFeatures).toHaveBeenCalledTimes(1);

        await act(async () => {
            vi.advanceTimersByTime(60_000);
        });
        expect(mockFetchFeatures).toHaveBeenCalledTimes(2);

        await act(async () => {
            vi.advanceTimersByTime(60_000);
        });
        expect(mockFetchFeatures).toHaveBeenCalledTimes(3);

        unmount();
    });

    it('fetches the RWA config whenever useAirdropPolling fetches feature flags', async () => {
        useAirdropStore.setState({ features: [] });
        const { unmount } = renderHook(() => useAirdropPolling());

        // Initial fetch
        expect(mockFetchConfig).toHaveBeenCalledTimes(1);

        // 60s interval
        await act(async () => {
            vi.advanceTimersByTime(60_000);
        });
        expect(mockFetchConfig).toHaveBeenCalledTimes(2);

        // Window focus
        const [, onFocus] = mockListen.mock.calls.find(([event]) => event === 'tauri://focus') ?? [];
        await act(async () => {
            (onFocus as () => void)();
        });
        expect(mockFetchConfig).toHaveBeenCalledTimes(3);
        expect(mockFetchFeatures).toHaveBeenCalledTimes(3);

        unmount();
    });

    it('cleans up previous ws-rx listener in useAutomaticOtpClaim when requestOtp is called again', async () => {
        useWalletStore.setState({ tari_address_base58: 'base58-addr' });
        useAirdropStore.setState({
            airdropTokens: { token: 'jwt-token', refreshToken: 'refresh-token' },
        });

        const unlistenFirst = vi.fn();
        const unlistenSecond = vi.fn();
        mockListen.mockResolvedValueOnce(unlistenFirst).mockResolvedValueOnce(unlistenSecond);

        const { result, unmount } = renderHook(() => useAutomaticOtpClaim());

        await act(async () => {
            await result.current.requestOtp('csrf-1');
        });
        expect(unlistenFirst).not.toHaveBeenCalled();

        await act(async () => {
            await result.current.requestOtp('csrf-2');
        });
        expect(unlistenFirst).toHaveBeenCalledTimes(1);
        expect(unlistenSecond).not.toHaveBeenCalled();

        unmount();
        expect(unlistenSecond).toHaveBeenCalledTimes(1);
    });

    describe('tranche automatic refresh', () => {
        let queryClient: QueryClient;
        const wrapper = ({ children }: React.PropsWithChildren) => (
            <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>
        );

        beforeEach(() => {
            vi.spyOn(document, 'hidden', 'get').mockReturnValue(false);
            useAirdropStore.setState({
                userDetails: {
                    user: {
                        is_bot: false,
                        twitter_followers: 10,
                        id: 'user-1',
                        referral_code: 'REF1',
                        yat_user_id: 'yat-1',
                        name: 'Test',
                        role: 'miner',
                        image_url: '',
                        rank: {
                            gems: 0,
                            shells: 0,
                            hammers: 0,
                            totalScore: 0,
                            rank: 'Bronze',
                        },
                    },
                },
            });

            queryClient = new QueryClient();
            vi.spyOn(queryClient, 'invalidateQueries').mockResolvedValue();
        });

        afterEach(() => void vi.restoreAllMocks());

        const spyOnError = () => vi.spyOn(console, 'error').mockImplementation(() => undefined);
        function deferred<T>() {
            let resolve!: (value: T) => void;
            const promise = new Promise<T>((done) => {
                resolve = done;
            });
            return { promise, resolve };
        }

        const focus = () => window.dispatchEvent(new Event('focus'));
        const visible = () => document.dispatchEvent(new Event('visibilitychange'));
        const dispatchReturn = (visibleFirst = false) => {
            for (const dispatch of visibleFirst ? [visible, focus] : [focus, visible]) dispatch();
        };
        const flushRefresh = () => act(() => vi.advanceTimersByTimeAsync(100));
        const returnAndFlush = async () => {
            act(dispatchReturn);
            await flushRefresh();
        };
        const mountRefresh = (enabled = true) =>
            renderHook((enabled) => useTrancheAutoRefresh({ enabled, notifyOnNewTranches: false }), {
                wrapper,
                initialProps: enabled,
            });

        it.each(['focus-first', 'visible-first'])(
            'test_return_burst_%s_refreshes_once_and_later_return_refreshes_again',
            async (order) => {
                mountRefresh();
                mountRefresh(false);
                act(() => dispatchReturn(order === 'visible-first'));
                expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
                await flushRefresh();
                expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
                expect(queryClient.invalidateQueries).toHaveBeenCalledExactlyOnceWith({ queryKey: ['tranche_status'] });
                await returnAndFlush();
                expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
                expect(queryClient.invalidateQueries).toHaveBeenCalledTimes(2);
            }
        );

        it.each(['focus', 'visibilitychange'])('test_single_visible_%s_refreshes_once', async (event) => {
            mountRefresh();
            act(event === 'focus' ? focus : visible);
            await flushRefresh();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
        });

        it('keeps a pending refresh when the success callback changes', async () => {
            const initial = vi.fn();
            const latest = vi.fn();
            const hook = renderHook((onRefreshSuccess) => useTrancheAutoRefresh({ onRefreshSuccess }), {
                wrapper,
                initialProps: initial,
            });
            act(dispatchReturn);
            hook.rerender(latest);
            await flushRefresh();
            expect(initial).not.toHaveBeenCalled();
            expect(latest).toHaveBeenCalledTimes(1);
        });

        it('test_hidden_events_start_no_refresh', async () => {
            mountRefresh();
            act(dispatchReturn);
            const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
            await flushRefresh();
            expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
            act(dispatchReturn);
            hidden.mockReturnValue(false);
            await flushRefresh();
            expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
        });

        it('keeps bearer tokens from callback errors out of refresh logs', async () => {
            const error = spyOnError();
            const onRefreshSuccess = () => {
                throw new Error('Bearer fixture-secret');
            };
            renderHook(() => useTrancheAutoRefresh({ onRefreshSuccess }), { wrapper });
            await returnAndFlush();
            expect(error).toHaveBeenCalledExactlyOnceWith('Tranche auto-refresh failed');
        });

        it('contains rejected automatic callbacks and allows the next refresh', async () => {
            const log = spyOnError();
            const failure = new Error('Bearer fixture-secret');
            const onRefreshSuccess = vi.fn().mockRejectedValueOnce(failure);
            const onRefreshError = vi.fn().mockRejectedValueOnce(failure);
            renderHook(() => useTrancheAutoRefresh({ onRefreshSuccess, onRefreshError }), { wrapper });
            await returnAndFlush();
            expect(onRefreshError).toHaveBeenCalledExactlyOnceWith(failure);
            expect(log).toHaveBeenCalledExactlyOnceWith('Tranche auto-refresh failed');
            await returnAndFlush();
            expect(onRefreshSuccess).toHaveBeenCalledTimes(2);
        });

        it('passes explicit refresh errors to the callback without logging secrets', async () => {
            const log = spyOnError();
            const failure = new Error('Bearer fixture-secret');
            const onRefreshError = vi.fn();
            vi.mocked(queryClient.invalidateQueries).mockRejectedValueOnce(failure);
            const hook = renderHook(() => useTrancheAutoRefresh({ enabled: false, onRefreshError }), { wrapper });
            await expect(hook.result.current.refreshTranches()).resolves.toBe(false);
            expect(onRefreshError).toHaveBeenCalledExactlyOnceWith(failure);
            expect(log).toHaveBeenCalledExactlyOnceWith('Tranche auto-refresh failed');
        });

        it('contains a throwing error callback and refreshes on the next return', async () => {
            spyOnError();
            const onRefreshError = vi.fn(() => {
                throw new Error('Bearer fixture-secret');
            });
            mockHandleTrancheRefresh.mockRejectedValueOnce(new Error('Refresh failed'));
            renderHook(() => useTrancheAutoRefresh({ onRefreshError }), { wrapper });
            await returnAndFlush();
            expect(onRefreshError).toHaveBeenCalledTimes(1);
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
            expect(queryClient.invalidateQueries).toHaveBeenCalledTimes(1);
        });

        it('retries on the next return after a failed refresh', async () => {
            const error = spyOnError();
            mockHandleTrancheRefresh.mockResolvedValueOnce(false);
            mountRefresh();
            await returnAndFlush();
            expect(error).toHaveBeenCalledWith('Failed to refresh tranche status');
            expect(queryClient.invalidateQueries).not.toHaveBeenCalled();
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
            expect(queryClient.invalidateQueries).toHaveBeenCalledTimes(1);
        });

        it('test_pending_refresh_unmount_clears_timer_and_listeners', async () => {
            const hook = mountRefresh();
            const timerCount = vi.getTimerCount();
            act(dispatchReturn);
            expect(vi.getTimerCount()).toBe(timerCount + 1);
            hook.unmount();
            expect(vi.getTimerCount()).toBe(timerCount);
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
        });

        it.each(['disabled', 'logged-out'])('test_pending_refresh_%s_clears_timer_and_blocks_events', async (state) => {
            const hook = mountRefresh();
            const timerCount = vi.getTimerCount();
            const { userDetails } = useAirdropStore.getState();
            act(dispatchReturn);
            if (state === 'disabled') hook.rerender(false);
            else act(() => useAirdropStore.setState({ userDetails: undefined }));
            expect(vi.getTimerCount()).toBe(timerCount);
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
            if (state === 'disabled') hook.rerender(true);
            else act(() => useAirdropStore.setState({ userDetails }));
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
        });

        function mockOverlappingRefreshes() {
            const first = deferred<boolean>();
            const second = deferred<boolean>();
            mockHandleTrancheRefresh.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
            return async () => {
                expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
                await act(async () => first.resolve(true));
                expect(queryClient.invalidateQueries).not.toHaveBeenCalled();
                await returnAndFlush();
                expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
                await act(async () => second.resolve(true));
                expect(queryClient.invalidateQueries).toHaveBeenCalledTimes(1);
            };
        }

        it('cancels pending timers and skips stale invalidations across account changes', async () => {
            const { userDetails } = useAirdropStore.getState();
            const switchUser = (id: string) =>
                act(() =>
                    useAirdropStore.setState({ userDetails: { ...userDetails!, user: { ...userDetails!.user, id } } })
                );
            const checkStaleCompletion = mockOverlappingRefreshes();
            mountRefresh();
            act(dispatchReturn);
            switchUser('user-2');
            await flushRefresh();
            expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
            await returnAndFlush();
            switchUser('user-3');
            await returnAndFlush();
            await checkStaleCompletion();
        });

        it('skips the success callback if unmounted during invalidation', async () => {
            const invalidation = deferred<void>();
            vi.mocked(queryClient.invalidateQueries).mockReturnValueOnce(invalidation.promise);
            const onRefreshSuccess = vi.fn();
            const hook = renderHook(() => useTrancheAutoRefresh({ onRefreshSuccess }), { wrapper });
            await returnAndFlush();
            expect(queryClient.invalidateQueries).toHaveBeenCalledTimes(1);
            hook.unmount();
            await act(async () => invalidation.resolve());
            expect(onRefreshSuccess).not.toHaveBeenCalled();
        });

        it('test_in_flight_refresh_ignores_events_until_invalidation_finishes', async () => {
            const invalidation = deferred<void>();
            vi.mocked(queryClient.invalidateQueries).mockReturnValueOnce(invalidation.promise);
            mountRefresh();
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
            await act(async () => invalidation.resolve());
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
        });

        it('test_stalled_automatic_refresh_allows_later_return_without_stale_completion_clearing_guard', async () => {
            const checkStaleCompletion = mockOverlappingRefreshes();
            mountRefresh();
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
            await act(() => vi.advanceTimersByTimeAsync(29_000));
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
            await act(() => vi.advanceTimersByTimeAsync(1_000));
            await returnAndFlush();
            await checkStaleCompletion();
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(3);
        });

        it('allows an explicit refresh without releasing the automatic refresh guard', async () => {
            const automatic = deferred<boolean>();
            mockHandleTrancheRefresh.mockReturnValueOnce(automatic.promise);
            const hook = mountRefresh();
            await returnAndFlush();
            await expect(hook.result.current.refreshTranches()).resolves.toBe(true);
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(2);
            await act(async () => automatic.resolve(true));
            expect(queryClient.invalidateQueries).toHaveBeenCalledTimes(2);
        });

        it('test_disabled_hook_explicit_refresh_still_works', async () => {
            const hook = mountRefresh(false);
            await returnAndFlush();
            expect(mockHandleTrancheRefresh).not.toHaveBeenCalled();
            await expect(hook.result.current.refreshTranches()).resolves.toBe(true);
            expect(mockHandleTrancheRefresh).toHaveBeenCalledTimes(1);
        });
    });
});
