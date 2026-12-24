import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import { StrictMode } from 'react';
vi.mock('../airdrop/utils/useHandleRequest', () => ({ handleAirdropRequest: vi.fn() }));
import { handleAirdropRequest } from '../airdrop/utils/useHandleRequest';
import { useIframeUrl } from './useIframeUrl';
import { DEFAULT_SWAPS_URL } from '@app/utils/iframeOrigin';
beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(handleAirdropRequest).mockReset();
});
afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
});
it('test_swap_outage_backoff_recovers_and_stops', async () => {
    const info = vi.spyOn(console, 'info').mockImplementation(() => undefined);
    vi.mocked(handleAirdropRequest)
        .mockRejectedValueOnce(new Error('offline'))
        .mockResolvedValueOnce(undefined)
        .mockResolvedValueOnce(undefined)
        .mockResolvedValueOnce({ url: 'https://tari.com/swaps?recovered=1' });
    const hook = renderHook(useIframeUrl, { wrapper: StrictMode });
    await act(async () => Promise.resolve());
    expect(handleAirdropRequest).toHaveBeenCalledTimes(1);
    await act(async () => vi.advanceTimersByTimeAsync(9999));
    expect(handleAirdropRequest).toHaveBeenCalledTimes(1);
    await act(async () => vi.advanceTimersByTimeAsync(200000));
    expect(hook.result.current).toBe('https://tari.com/swaps?recovered=1');
    expect(handleAirdropRequest).toHaveBeenCalledTimes(4);
    expect(info).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
});
it('test_swap_unmount_ignores_stale_response_and_stops_retry', async () => {
    let resolve!: (v: { url: string }) => void;
    vi.mocked(handleAirdropRequest).mockReturnValueOnce(
        new Promise<{ url: string }>((r) => {
            resolve = r;
        })
    );
    const hook = renderHook(useIframeUrl);
    await act(async () => Promise.resolve());
    expect(handleAirdropRequest).toHaveBeenCalledTimes(1);
    hook.unmount();
    await act(async () => {
        resolve({ url: 'https://tari.com/swaps' });
        await vi.advanceTimersByTimeAsync(120000);
    });
    expect(handleAirdropRequest).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
});
it('test_swap_returned_url_still_uses_allowlist', async () => {
    vi.mocked(handleAirdropRequest).mockResolvedValue({ url: 'https://evil.example/swaps' });
    const hook = renderHook(useIframeUrl);
    await act(async () => Promise.resolve());
    expect(handleAirdropRequest).toHaveBeenCalledTimes(1);
    expect(hook.result.current).toBe(DEFAULT_SWAPS_URL);
    expect(vi.getTimerCount()).toBe(0);
});
