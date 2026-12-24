import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act, renderHook } from '@testing-library/react';
import { TOWER_CANVAS_ID } from '@app/store/types/ui.ts';
import { useUIStore } from '@app/store/useUIStore.ts';

const mockRemoveTowerAnimation = vi.fn();

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));
vi.mock('@tari-project/tari-tower', () => ({
    loadTowerAnimation: vi.fn(),
    removeTowerAnimation: (...args: unknown[]) => mockRemoveTowerAnimation(...args),
    setAnimationProperties: vi.fn(),
    setAnimationState: vi.fn(),
}));

import { useTowerCanvasPause } from './useTowerCanvasPause';
import { removeAnimation } from '@app/store/actions/uiStoreActions.ts';

function addCanvas(id?: string) {
    const canvas = document.createElement('canvas');
    if (id) canvas.id = id;
    document.body.appendChild(canvas);
    return canvas;
}

describe('useTowerCanvasPause', () => {
    let tower: HTMLCanvasElement;

    beforeEach(() => {
        useUIStore.setState({ towerInitalized: true });
        tower = addCanvas(TOWER_CANVAS_ID);
    });

    afterEach(() => {
        document.body.innerHTML = '';
        mockRemoveTowerAnimation.mockReset();
    });

    it('test_pause_tower_canvas_removes_id_and_hides', () => {
        renderHook(() => useTowerCanvasPause(true));
        expect(tower.hasAttribute('id')).toBe(false);
        expect(tower.style.display).toBe('none');
        expect(document.getElementById(TOWER_CANVAS_ID)).toBeNull();
    });

    it('test_not_paused_leaves_canvas_untouched', () => {
        renderHook(() => useTowerCanvasPause(false));
        expect(tower.id).toBe(TOWER_CANVAS_ID);
        expect(tower.style.display).toBe('');
    });

    it('test_restore_reids_same_element_only', () => {
        const { rerender } = renderHook(({ paused }) => useTowerCanvasPause(paused), {
            initialProps: { paused: true },
        });
        // Another id-less canvas appears while the tower is paused; it must never get the tower id.
        const other = addCanvas();
        rerender({ paused: false });
        expect(tower.id).toBe(TOWER_CANVAS_ID);
        expect(tower.style.display).toBe('');
        expect(other.hasAttribute('id')).toBe(false);
        expect(document.getElementById(TOWER_CANVAS_ID)).toBe(tower);
    });

    it('test_unmount_while_paused_restores_canvas', () => {
        const { unmount } = renderHook(() => useTowerCanvasPause(true));
        unmount();
        expect(tower.id).toBe(TOWER_CANVAS_ID);
        expect(tower.style.display).toBe('');
    });

    it('test_tower_created_while_paused_gets_paused', () => {
        tower.remove();
        useUIStore.setState({ towerInitalized: false });
        renderHook(() => useTowerCanvasPause(true));
        const late = addCanvas(TOWER_CANVAS_ID);
        act(() => useUIStore.setState({ towerInitalized: true }));
        expect(late.hasAttribute('id')).toBe(false);
        expect(late.style.display).toBe('none');
    });

    it('test_remove_animation_while_paused_restores_id_before_destroy', async () => {
        let idAtDestroy: HTMLElement | null = null;
        mockRemoveTowerAnimation.mockImplementation(async () => {
            idAtDestroy = document.getElementById(TOWER_CANVAS_ID);
            return true;
        });
        renderHook(() => useTowerCanvasPause(true));
        expect(document.getElementById(TOWER_CANVAS_ID)).toBeNull();
        await act(async () => {
            await removeAnimation();
        });
        expect(mockRemoveTowerAnimation).toHaveBeenCalledWith({ canvasId: TOWER_CANVAS_ID });
        expect(idAtDestroy).toBe(tower);
        expect(useUIStore.getState().towerInitalized).toBe(false);
    });

    it('test_pause_during_destroy_is_skipped_so_stop_animation_finishes', async () => {
        let finishDestroy: (removed: boolean) => void = () => undefined;
        mockRemoveTowerAnimation.mockImplementation(() => new Promise<boolean>((resolve) => (finishDestroy = resolve)));
        const { rerender } = renderHook(({ paused }) => useTowerCanvasPause(paused), {
            initialProps: { paused: false },
        });
        let removal: Promise<void> = Promise.resolve();
        act(() => {
            removal = removeAnimation();
        });
        rerender({ paused: true });
        expect(document.getElementById(TOWER_CANVAS_ID)).toBe(tower);
        await act(async () => {
            finishDestroy(true);
            await removal;
        });
        expect(useUIStore.getState().towerInitalized).toBe(false);
    });
});
