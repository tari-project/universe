import { useEffect, useState } from 'react';
import { handleAirdropRequest } from '../airdrop/utils/useHandleRequest';
import { DEFAULT_SWAPS_URL, resolveSwapIframeUrl } from '@app/utils/iframeOrigin';

export const useIframeUrl = () => {
    const [url, setUrl] = useState(DEFAULT_SWAPS_URL);
    useEffect(() => {
        let cancelled = false;
        let timer: ReturnType<typeof setTimeout> | undefined;
        let delay = 10000;
        const fetchUrl = async () => {
            const data = await handleAirdropRequest<{ url: string }>({
                path: '/swaps/url',
                method: 'GET',
                publicRequest: true,
            }).catch(() => undefined);
            if (cancelled) return;
            if (data?.url) return setUrl(resolveSwapIframeUrl(data.url));
            timer = setTimeout(fetchUrl, delay);
            delay = Math.min(delay * 2, 60000);
        };
        // Let Strict Mode clean up its first effect before starting the request.
        queueMicrotask(() => {
            if (!cancelled) void fetchUrl();
        });
        return () => {
            cancelled = true;
            clearTimeout(timer);
        };
    }, []);
    return url;
};
