import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@app/test/test-utils';
import { useWalletStore } from '@app/store/useWalletStore.ts';
import ActionCopyAddress from './ActionCopyAddress';

vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));

describe('ActionCopyAddress', () => {
    it('renders the address popover outside the wallet card so the L2 panel cannot cover it', async () => {
        useWalletStore.setState({ tari_address_base58: '12CDEFGHIJKLMNOPQRSTUVWXYZabcdef' });
        const { container } = render(
            <div style={{ position: 'relative', zIndex: 1 }}>
                <ActionCopyAddress />
            </div>
        );

        fireEvent.mouseEnter(screen.getByTestId('wallet-copy-address'));

        const tooltip = await screen.findByTestId('wallet-copy-address-tooltip');
        expect(container.contains(tooltip)).toBe(false);
        expect(document.body.contains(tooltip)).toBe(true);
        expect(tooltip).toHaveStyle({ zIndex: '100' });
    });
});
