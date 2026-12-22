import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { fireEvent, render, screen } from '@app/test/test-utils';
import { useWalletStore } from '@app/store/useWalletStore.ts';
import { useSecurityStore } from '@app/store/useSecurityStore.ts';
import { useSetupStore } from '@app/store/useSetupStore';
import { AppModule, AppModuleStatus } from '@app/store/types/setup.ts';
import SecureWalletWarning from './SecureWalletWarning';

vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));

describe('SecureWalletWarning (#3518)', () => {
    beforeEach(() => {
        useSetupStore.setState((state) => ({
            app_modules: {
                ...state.app_modules,
                [AppModule.Wallet]: { ...state.app_modules[AppModule.Wallet], status: AppModuleStatus.Initialized },
            },
        }));
        useWalletStore.setState({ is_seed_backed_up: true });
    });

    it('renders nothing while the PIN state is unknown', () => {
        useWalletStore.setState({ is_pin_locked: undefined });
        const { container } = render(<SecureWalletWarning $isScrolled={false} isExchangeMiner={true} />);
        expect(container.firstChild).toBeNull();
    });

    it('shows the warning when the wallet is known to have no PIN', () => {
        useWalletStore.setState({ is_pin_locked: false });
        const { container } = render(<SecureWalletWarning $isScrolled={false} isExchangeMiner={true} />);
        expect(container.firstChild).not.toBeNull();
    });

    it('hides the warning when a PIN is set', () => {
        useWalletStore.setState({ is_pin_locked: true });
        const { container } = render(<SecureWalletWarning $isScrolled={false} isExchangeMiner={true} />);
        expect(container.firstChild).toBeNull();
    });

    it('asks the backend for a PIN prompt for an exchange miner', () => {
        vi.mocked(invoke).mockClear();
        useSecurityStore.setState({ modal: null });
        useWalletStore.setState({ is_pin_locked: false });
        render(<SecureWalletWarning $isScrolled={false} isExchangeMiner={true} />);
        fireEvent.click(screen.getByRole('button'));
        expect(invoke).toHaveBeenCalledWith('create_pin');
        expect(useSecurityStore.getState().modal).toBeNull();
    });

    it('opens the intro for everyone else', () => {
        vi.mocked(invoke).mockClear();
        useSecurityStore.setState({ modal: null });
        useWalletStore.setState({ is_pin_locked: false });
        render(<SecureWalletWarning $isScrolled={false} isExchangeMiner={false} />);
        fireEvent.click(screen.getByRole('button'));
        expect(invoke).not.toHaveBeenCalledWith('create_pin');
        expect(useSecurityStore.getState().modal).toBe('intro');
    });
});
