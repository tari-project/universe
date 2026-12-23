import { render } from '@app/test/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@app/hooks/swap/useIframeUrl', () => ({ useIframeUrl: () => 'https://tari.com/swaps' }));
vi.mock('@app/store', () => ({
    useUIStore: (selector: (state: { theme: string }) => unknown) => selector({ theme: 'light' }),
}));
vi.mock('@app/hooks/swap/useIframeMessage', async (importOriginal) => ({
    ...(await importOriginal<typeof import('@app/hooks/swap/useIframeMessage')>()),
    useIframeMessage: vi.fn(),
}));
vi.mock('@app/containers/floating/SwapDialogs/sections/SwapConfirmation/SwapConfirmation', () => ({
    SwapConfirmation: () => null,
}));
vi.mock('@app/containers/floating/SwapDialogs/sections/ProcessingTransaction/ProcessingTransaction', () => ({
    ProcessingTransaction: () => null,
}));
vi.mock('@app/containers/floating/SwapDialogs/sections/SignMessage/SignApprovalMessage', () => ({
    SignApprovalMessage: () => null,
}));

import { Swap } from './Swap';

describe('Swap iframe', () => {
    beforeEach(() => vi.useFakeTimers());
    afterEach(() => {
        vi.clearAllTimers();
        vi.useRealTimers();
    });

    it('keeps scripts and origin checks working without allowing top navigation', () => {
        const { getByTitle } = render(<Swap />);
        const tokens = (getByTitle('Swap Iframe').getAttribute('sandbox') ?? '').split(' ');

        expect(tokens).toContain('allow-scripts');
        expect(tokens).toContain('allow-same-origin');
        expect(tokens).not.toContain('allow-top-navigation');
        expect(tokens).not.toContain('allow-top-navigation-by-user-activation');
    });
});
