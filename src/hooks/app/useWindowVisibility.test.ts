import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, renderHook, waitFor } from '@testing-library/react';

type FocusHandler = (event: { payload: boolean }) => void;

const mockIsMinimized = vi.fn<() => Promise<boolean>>();
const mockUnlisten = vi.fn();
let focusHandler: FocusHandler | undefined;
let resolveUnlisten: ((fn: () => void) => void) | undefined;
let deferUnlisten = false;
let outsideTauri = false;

vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () => {
        if (outsideTauri) throw new Error('window.__TAURI_INTERNALS__ is undefined');
        return {
            isMinimized: () => mockIsMinimized(),
            onFocusChanged: (handler: FocusHandler) => {
                focusHandler = handler;
                if (deferUnlisten) {
                    return new Promise<() => void>((resolve) => {
                        resolveUnlisten = resolve;
                    });
                }
                return Promise.resolve(mockUnlisten);
            },
        };
    },
}));

import { useWindowVisibility } from './useWindowVisibility';

let hidden = false;

function setHidden(value: boolean) {
    hidden = value;
    document.dispatchEvent(new Event('visibilitychange'));
}

describe('useWindowVisibility', () => {
    beforeEach(() => {
        hidden = false;
        focusHandler = undefined;
        resolveUnlisten = undefined;
        deferUnlisten = false;
        outsideTauri = false;
        mockIsMinimized.mockReset().mockResolvedValue(false);
        mockUnlisten.mockReset();
        Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
    });

    afterEach(() => {
        vi.restoreAllMocks();
    });

    it('test_initial_state_visible_document_returns_false', () => {
        const { result } = renderHook(() => useWindowVisibility());
        expect(result.current).toBe(false);
    });

    it('test_initial_state_hidden_document_returns_true', () => {
        hidden = true;
        const { result } = renderHook(() => useWindowVisibility());
        expect(result.current).toBe(true);
    });

    it('test_visibilitychange_hidden_then_visible_tracks_document_hidden', () => {
        const { result } = renderHook(() => useWindowVisibility());
        act(() => setHidden(true));
        expect(result.current).toBe(true);
        act(() => setHidden(false));
        expect(result.current).toBe(false);
    });

    it('test_minimized_at_mount_returns_true', async () => {
        mockIsMinimized.mockResolvedValue(true);
        const { result } = renderHook(() => useWindowVisibility());
        await waitFor(() => expect(result.current).toBe(true));
    });

    it('test_focus_changed_unfocused_while_document_hidden_returns_true', async () => {
        const { result } = renderHook(() => useWindowVisibility());
        await waitFor(() => expect(focusHandler).toBeDefined());
        hidden = true;
        act(() => focusHandler?.({ payload: false }));
        expect(result.current).toBe(true);
    });

    it('test_focus_changed_unfocused_while_document_visible_stays_false', async () => {
        const { result } = renderHook(() => useWindowVisibility());
        await waitFor(() => expect(focusHandler).toBeDefined());
        act(() => focusHandler?.({ payload: false }));
        expect(result.current).toBe(false);
    });

    it('test_focus_changed_focused_after_minimized_returns_false', async () => {
        mockIsMinimized.mockResolvedValue(true);
        const { result } = renderHook(() => useWindowVisibility());
        await waitFor(() => expect(result.current).toBe(true));
        act(() => focusHandler?.({ payload: true }));
        expect(result.current).toBe(false);
    });

    it('test_unmount_removes_visibilitychange_listener_and_focus_unlisten', async () => {
        const removeSpy = vi.spyOn(document, 'removeEventListener');
        const { unmount } = renderHook(() => useWindowVisibility());
        await waitFor(() => expect(focusHandler).toBeDefined());
        await act(async () => {
            await Promise.resolve();
        });
        unmount();
        expect(removeSpy).toHaveBeenCalledWith('visibilitychange', expect.any(Function));
        expect(mockUnlisten).toHaveBeenCalledTimes(1);
    });

    it('test_unmount_before_unlisten_resolves_calls_unlisten_on_arrival', async () => {
        deferUnlisten = true;
        const { unmount } = renderHook(() => useWindowVisibility());
        await waitFor(() => expect(resolveUnlisten).toBeDefined());
        unmount();
        expect(mockUnlisten).not.toHaveBeenCalled();
        await act(async () => {
            resolveUnlisten?.(mockUnlisten);
            await Promise.resolve();
        });
        expect(mockUnlisten).toHaveBeenCalledTimes(1);
    });

    it('test_outside_tauri_does_not_throw_and_tracks_document', () => {
        outsideTauri = true;
        const { result, unmount } = renderHook(() => useWindowVisibility());
        expect(result.current).toBe(false);
        act(() => setHidden(true));
        expect(result.current).toBe(true);
        expect(() => unmount()).not.toThrow();
    });

    it('test_tauri_calls_rejecting_are_swallowed', async () => {
        mockIsMinimized.mockRejectedValue(new Error('no window'));
        const { result } = renderHook(() => useWindowVisibility());
        await act(async () => {
            await Promise.resolve();
        });
        expect(result.current).toBe(false);
    });
});
