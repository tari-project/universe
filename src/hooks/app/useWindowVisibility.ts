import { useEffect, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';

/** True while the app window is hidden (backgrounded tab, minimised, or unfocused while hidden). */
export function useWindowVisibility() {
    const [isHidden, setIsHidden] = useState(() => document.hidden);

    useEffect(() => {
        let cancelled = false;
        let unlisten: (() => void) | undefined;

        const onVisibilityChange = () => setIsHidden(document.hidden);
        document.addEventListener('visibilitychange', onVisibilityChange);

        // Outside Tauri (plain web, vitest) getCurrentWindow throws; the document listener still works.
        try {
            const appWindow = getCurrentWindow();
            appWindow
                .isMinimized()
                .then((minimized) => {
                    if (minimized && !cancelled) setIsHidden(true);
                })
                .catch(() => undefined);
            appWindow
                .onFocusChanged(({ payload: focused }) => {
                    if (focused) setIsHidden(false);
                    else if (document.hidden) setIsHidden(true);
                })
                .then((fn) => {
                    if (cancelled) fn();
                    else unlisten = fn;
                })
                .catch(() => undefined);
        } catch {
            // Not running under Tauri.
        }

        return () => {
            cancelled = true;
            document.removeEventListener('visibilitychange', onVisibilityChange);
            unlisten?.();
        };
    }, []);

    return isHidden;
}
