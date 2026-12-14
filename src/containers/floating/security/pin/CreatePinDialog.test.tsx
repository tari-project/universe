import { beforeEach, describe, expect, it, vi } from 'vitest';
import { emit } from '@tauri-apps/api/event';
import { fireEvent, render, screen, waitFor } from '@app/test/test-utils';
import { useSecurityStore } from '@app/store/useSecurityStore.ts';
import { useWalletStore } from '@app/store/useWalletStore.ts';
import { handlePinLocked } from '@app/store/actions/walletStoreActions.ts';
import CreatePinDialog from './CreatePinDialog';

vi.mock('@tauri-apps/api/event', () => ({ emit: vi.fn(() => Promise.resolve()) }));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));

function typePin(pin: string) {
    const digits = screen.getByTestId('pin-input').querySelectorAll('input');
    pin.split('').forEach((digit, i) => fireEvent.change(digits[i], { target: { value: digit } }));
}

function pinResponses() {
    return vi.mocked(emit).mock.calls.filter(([event]) => event === 'pin-dialog-response');
}

describe('CreatePinDialog', () => {
    beforeEach(() => {
        vi.mocked(emit).mockClear();
        useWalletStore.setState({ is_pin_locked: false });
        useSecurityStore.setState({ modal: 'create_pin', pinPromptId: 3 });
    });

    it('goes back to the create step without answering the prompt after a mismatched confirmation', async () => {
        render(<CreatePinDialog />);

        typePin('135790');
        fireEvent.click(screen.getByTestId('pin-create-submit'));
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeDisabled());
        typePin('111111');
        await screen.findByTestId('pin-error');

        const secondary = screen.getByTestId('pin-create-secondary');
        expect(secondary).toHaveAttribute('type', 'button');
        fireEvent.click(secondary);

        await waitFor(() => expect(screen.queryByTestId('pin-error')).not.toBeInTheDocument());
        expect(screen.getByText('security.pin.explainer')).toBeInTheDocument();
        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();
        expect(pinResponses()).toHaveLength(0);
    });

    it('shows the completion screen only once the backend reports the PIN', async () => {
        render(<CreatePinDialog />);

        typePin('135790');
        fireEvent.click(screen.getByTestId('pin-create-submit'));
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeDisabled());
        typePin('135790');
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeEnabled());
        fireEvent.click(screen.getByTestId('pin-create-submit'));

        await waitFor(() => expect(pinResponses()).toEqual([['pin-dialog-response', { id: 3, pin: '135790' }]]));
        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();
        expect(screen.getByTestId('pin-create-submit')).toBeDisabled();

        handlePinLocked(true);

        expect(await screen.findByText('common.all-done')).toBeInTheDocument();
    });

    it('does not carry a submitted PIN over to the next prompt', async () => {
        const { rerender } = render(<CreatePinDialog />);

        typePin('135790');
        fireEvent.click(screen.getByTestId('pin-create-submit'));
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeDisabled());
        typePin('135790');
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeEnabled());
        fireEvent.click(screen.getByTestId('pin-create-submit'));
        await waitFor(() => expect(pinResponses()).toHaveLength(1));

        useSecurityStore.setState({ pinPromptId: 4 });
        handlePinLocked(true);
        rerender(<CreatePinDialog />);

        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();
    });
});
