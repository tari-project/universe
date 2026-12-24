import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
const mocks = vi.hoisted(() => ({
    tip: undefined as { timestamp: number } | undefined,
    schedule: undefined as { durationHours: number; timeStamp: number } | undefined,
    query: vi.fn(),
}));
vi.mock('./useBlockTip', () => ({ useBlockTip: () => ({ data: mocks.tip }) }));
vi.mock('@tanstack/react-query', () => ({ useQuery: mocks.query }));
vi.mock('@app/utils', () => ({ defaultHeaders: {} }));
vi.mock('@app/store', () => ({
    useConfigUIStore: (s: (v: unknown) => unknown) => s({ visual_mode: true }),
    useMiningStore: (s: (v: unknown) => unknown) => s({ selectedResumeDuration: mocks.schedule }),
    useBlockchainVisualisationStore: (s: (v: unknown) => unknown) => s({ latestBlockHeight: 20 }),
    processNewBlock: vi.fn(),
}));
vi.mock('@app/store/selectors/miningStoreSelectors.ts', () => ({ getIsMining: () => true }));
import { processNewBlock } from '@app/store';
import useBlockTime from './useBlockTime';
import { useFetchExplorerData } from './useFetchExplorerData';
import useResumeCountdown from '@app/containers/navigation/components/MiningButtonCombined/useResumeCountdown';
beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(100000);
    mocks.tip = undefined;
    mocks.schedule = undefined;
    mocks.query.mockReturnValue({ data: [], isLoading: false });
});
afterEach(() => {
    vi.useRealTimers();
});
it('test_explorer_empty_and_catching_up_safe_ten_second_poll', () => {
    renderHook(useFetchExplorerData);
    const options = mocks.query.mock.lastCall![0];
    expect(options.refetchInterval({ state: { data: [] } })).toBe(30000);
    expect(options.refetchInterval({ state: { data: [{ height: 10 }] } })).toBe(10000);
});
it('test_block_consumers_share_clock_and_current_tip', () => {
    const a = renderHook(useBlockTime);
    const b = renderHook(useBlockTime);
    expect(vi.getTimerCount()).toBe(1);
    act(() => vi.advanceTimersByTime(2000));
    expect(a.result.current.currentTimeShort).toBe('00:00');
    mocks.tip = { timestamp: 0 };
    a.rerender();
    expect(a.result.current.currentTimeShort).toBe('00:00');
    expect(a.result.current.currentTimeParts).toMatchObject({ minutes: '00', seconds: '00' });
    mocks.tip = { timestamp: 40 };
    a.rerender();
    b.rerender();
    expect(a.result.current.currentTimeShort).toBe('01:02');
    expect(a.result.current.currentTimeParts).toMatchObject({ minutes: '01', seconds: '02' });
    act(() => vi.advanceTimersByTime(1000));
    expect(b.result.current.currentTimeShort).toBe('01:03');
    mocks.tip = { timestamp: 102 };
    a.rerender();
    expect(a.result.current.currentTimeShort).toBe('00:01');
    mocks.tip = { timestamp: 200 };
    a.rerender();
    expect(a.result.current.currentTimeShort).toBe('00:00');
    a.unmount();
    expect(vi.getTimerCount()).toBe(1);
    b.unmount();
    expect(vi.getTimerCount()).toBe(0);
});
it('test_resume_idle_no_timer_and_schedule_updates', () => {
    const hook = renderHook(useResumeCountdown);
    expect(vi.getTimerCount()).toBe(0);
    mocks.schedule = { durationHours: 0.01, timeStamp: Date.now() };
    hook.rerender();
    expect(hook.result.current.displayString).toBe('00:36');
    act(() => vi.advanceTimersByTime(1000));
    expect(hook.result.current.displayString).toBe('00:35');
    mocks.schedule = undefined;
    hook.rerender();
    expect(hook.result.current.displayString).toBeUndefined();
    expect(vi.getTimerCount()).toBe(0);
});

it('stops counting when the pause expires before the schedule is cleared', () => {
    mocks.schedule = { durationHours: 0.01, timeStamp: Date.now() - 500 };
    const hook = renderHook(useResumeCountdown);
    act(() => vi.advanceTimersByTime(500));
    expect(hook.result.current.displayString).toBe('00:35');
    act(() => vi.advanceTimersByTime(34500));
    expect(hook.result.current.displayString).toBe('00:01');
    expect(hook.result.current.fullTimeString).toBe('Mining will auto-resume in ~01 second');
    act(() => vi.advanceTimersByTime(500));
    expect(hook.result.current.displayString).toBeUndefined();
    expect(hook.result.current.fullTimeString).toBeUndefined();
    expect(vi.getTimerCount()).toBe(0);
    hook.rerender();
    expect(vi.getTimerCount()).toBe(0);
});

it('switches to seconds as soon as the pause drops below one hour', () => {
    mocks.schedule = { durationHours: 1, timeStamp: Date.now() };
    const hook = renderHook(useResumeCountdown);
    expect(hook.result.current.displayString).toBe('01:00');
    act(() => vi.advanceTimersByTime(1000));
    expect(hook.result.current.displayString).toBe('59:59');
    act(() => vi.advanceTimersByTime(1000));
    expect(hook.result.current.displayString).toBe('59:58');
});

it('processes the next explorer tip after a window lookup fails', async ({ onTestFinished }) => {
    const log = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    onTestFinished(log.mockRestore);
    vi.mocked(processNewBlock).mockRejectedValueOnce(new Error('window unavailable')).mockResolvedValueOnce();
    mocks.query.mockReturnValue({ data: [{ height: 20 }], isLoading: false });
    const hook = renderHook(useFetchExplorerData);
    await act(async () => Promise.resolve());
    mocks.query.mockReturnValue({ data: [{ height: 21 }], isLoading: false });
    hook.rerender();
    expect(processNewBlock).toHaveBeenCalledTimes(2);
});

it('ignores malformed explorer timestamps in both block clocks', () => {
    mocks.tip = { timestamp: -1 };
    const hook = renderHook(useBlockTime);
    expect(hook.result.current.currentTimeShort).toBe('00:00');
    expect(hook.result.current.currentTimeParts).toMatchObject({ minutes: '00', seconds: '00' });
});
