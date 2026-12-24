import { useEffect } from 'react';
import { TOWER_CANVAS_ID } from '@app/store/types/ui.ts';
import { useUIStore } from '@app/store/useUIStore.ts';

// tari-tower's frame loop and its destroy path both bail when no element has the canvas id,
// so dropping the id pauses WebGL drawing. We keep the exact element so only it gets the id back.
let pausedCanvas: HTMLElement | null = null;
// The destroy waits on the frame loop to finish the stop animation, so pausing mid-destroy would hang it.
let destroying = false;

function pauseTowerCanvas() {
    if (destroying) return;
    const canvas = document.getElementById(TOWER_CANVAS_ID);
    if (!canvas) return;
    pausedCanvas = canvas;
    // The #tower-canvas rule stops matching once the id is gone, so hide it inline.
    canvas.style.display = 'none';
    canvas.removeAttribute('id');
}

function restoreTowerCanvas() {
    if (!pausedCanvas) return;
    pausedCanvas.id = TOWER_CANVAS_ID;
    pausedCanvas.style.removeProperty('display');
    pausedCanvas = null;
}

export async function withTowerCanvasRestored<T>(destroy: () => Promise<T>) {
    restoreTowerCanvas();
    destroying = true;
    try {
        return await destroy();
    } finally {
        destroying = false;
    }
}

export function useTowerCanvasPause(paused: boolean) {
    const towerInitalized = useUIStore((s) => s.towerInitalized);

    useEffect(() => {
        if (!paused) return;
        pauseTowerCanvas();
        return restoreTowerCanvas;
    }, [paused, towerInitalized]);
}
