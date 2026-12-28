import { act, fireEvent, render, screen, waitFor } from '@app/test/test-utils';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LazyMotion, domMax } from 'motion/react';
import { open } from '@tauri-apps/plugin-shell';
import { useMiningStore } from '@app/store/useMiningStore';
import { Network } from '@app/utils/network';
import { BridgeFunding } from './BridgeFunding';

vi.mock('@app/store', () => import('@app/store/useMiningStore'));
vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn() }));

function renderPicker() {
    render(
        <LazyMotion features={domMax} strict>
            <BridgeFunding />
        </LazyMotion>
    );
}

describe('Bridge funding for Buy Tari', () => {
    beforeEach(() => {
        vi.mocked(open).mockReset().mockResolvedValue(undefined);
        useMiningStore.setState({ network: Network.MainNet });
    });

    afterEach(() => {
        useMiningStore.setState({ network: undefined });
    });

    it('hides the action on test networks and when the network is unknown', () => {
        useMiningStore.setState({ network: undefined });
        renderPicker();
        expect(screen.queryByRole('button')).toBeNull();
        act(() => useMiningStore.setState({ network: Network.NextNet }));
        expect(screen.queryByRole('button')).toBeNull();
        expect(open).not.toHaveBeenCalled();
    });

    it('lets users cancel without opening the browser', async () => {
        renderPicker();
        fireEvent.click(screen.getByText('swap.bridge-eth'));
        await waitFor(() => expect(screen.getByText('swap.bridge-review')).toBeVisible());
        fireEvent.click(screen.getByTestId('modal-close'));
        await waitFor(() => expect(screen.queryByText('swap.bridge-review')).toBeNull());
        expect(open).not.toHaveBeenCalled();
    });

    it.each(['Base', 'Arbitrum', 'Optimism'].flatMap((source) => ['ETH', 'USDC'].map((asset) => [source, asset])))(
        'opens only the %s %s market to ETH on Ethereum',
        async (source, asset) => {
            renderPicker();
            fireEvent.click(screen.getByText('swap.bridge-eth'));
            const button = await screen.findByRole('button', { name: `${source} ${asset} → Ethereum ETH` });
            expect(open).not.toHaveBeenCalled();
            fireEvent.click(button);
            await waitFor(() => expect(open).toHaveBeenCalledTimes(1));
            expect(open).toHaveBeenCalledWith(
                `https://www.bitpont.com/bridge/${source.toLowerCase()}/${asset.toLowerCase()}/ethereum/eth/`
            );
        }
    );

    it('keeps the picker available when the browser fails to open', async () => {
        vi.mocked(open).mockRejectedValueOnce(new Error('Browser unavailable'));
        renderPicker();
        fireEvent.click(screen.getByText('swap.bridge-eth'));
        const button = await screen.findByRole('button', { name: 'Base ETH → Ethereum ETH' });
        fireEvent.click(button);
        expect(await screen.findByRole('alert')).toHaveTextContent('swap.bridge-error');
        expect(button).toBeEnabled();
    });
});
