import { describe, it, expect, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import useAirdropWebsocket from './useRustWebsocket';
const { listen } = vi.hoisted(() => ({ listen: vi.fn().mockResolvedValue(vi.fn()) }));
vi.mock('@tauri-apps/api/event', () => ({ listen }));
vi.mock('@app/store', () => ({ useAirdropStore: () => 'user' }));
vi.mock('./useHandleWsUserIdEvent', () => ({ useHandleWsUserIdEvent: () => vi.fn() }));
vi.mock('./useHandleWsGlobalEvent', () => ({ useHandleWsGlobalEvent: () => vi.fn() }));
vi.mock('./useSendWsMessage', () => ({}));

describe('websocket status logging', () => {
    it('test_identical_status_strings_log_once_and_changes_log_again', async () => {
        const info = vi.spyOn(console, 'info').mockImplementation(() => undefined);
        const { unmount } = renderHook(() => useAirdropWebsocket());
        const handler = listen.mock.calls.find(([name]) => name === 'ws-status-change')![1];
        await act(async () => {
            for (const payload of ['connected', 'connected', 'disconnected', 'disconnected', 'connected']) {
                handler({ payload });
            }
        });
        expect(info.mock.calls).toEqual([
            ['websocket status changed:', 'connected'],
            ['websocket status changed:', 'disconnected'],
            ['websocket status changed:', 'connected'],
        ]);
        unmount();
        handler({ payload: 'disconnected' });
        expect(info).toHaveBeenCalledTimes(3);
        info.mockRestore();
    });
});
