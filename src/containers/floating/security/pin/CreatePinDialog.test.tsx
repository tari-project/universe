import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { emit } from '@tauri-apps/api/event';
import { act, fireEvent, render, screen, waitFor } from '@app/test/test-utils';
import { closePinPrompt, useSecurityStore } from '@app/store/useSecurityStore.ts';
import { handlePinLocked } from '@app/store/actions/walletStoreActions.ts';
import CreatePin from '@app/components/security/pin/CreatePin.tsx';
import CreatePinDialog from './CreatePinDialog';

vi.mock('@tauri-apps/api/event', () => ({ emit: vi.fn(() => Promise.resolve()) }));
// FloatingFocusManager re-runs its focus trap on every digit's focus move, which made each dialog
// test several times slower and timed out under coverage on a loaded runner. Focus trapping isn't
// what these tests check.
vi.mock('@floating-ui/react', async (importOriginal) => ({
    ...(await importOriginal<typeof import('@floating-ui/react')>()),
    FloatingFocusManager: ({ children }: { children: ReactNode }) => children,
}));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));

function enterDigits(pin: string) {
    screen
        .getByTestId('pin-input')
        .querySelectorAll('input')
        .forEach((input, i) => fireEvent.change(input, { target: { value: pin[i] } }));
}

async function createAndConfirm(first: string, second: string) {
    enterDigits(first);
    await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeEnabled());
    fireEvent.click(screen.getByTestId('pin-create-submit'));
    // The confirm step hides the explainer.
    await waitFor(() => expect(screen.queryByText('security.pin.explainer')).not.toBeInTheDocument());
    enterDigits(second);
}

function pinResponses() {
    return vi.mocked(emit).mock.calls.filter(([name]) => name === 'pin-dialog-response');
}

describe('CreatePin', () => {
    // Rendered on its own: the guard lives in CreatePin, and a spy shows exactly what it submitted.
    it('submits only a confirmation that matches the first PIN', async () => {
        const onSubmit = vi.fn();
        render(<CreatePin onSubmit={onSubmit} />);
        await createAndConfirm('135790', '111111');
        const form = screen.getByTestId('pin-create-submit').closest('form') as HTMLFormElement;
        fireEvent.submit(form);
        enterDigits('135790');
        fireEvent.submit(form);

        // Submits run in order, so once the matching one lands the mismatched one has finished too.
        await waitFor(() => expect(onSubmit).toHaveBeenCalled());
        expect(onSubmit.mock.calls).toEqual([['135790']]);
    });
});

describe('CreatePinDialog', () => {
    beforeEach(() => {
        vi.mocked(emit).mockClear();
        useSecurityStore.setState({ modal: 'create_pin', pinPromptId: 5, pinCreatedPromptId: null });
        handlePinLocked(false);
    });

    it('goes back to the create step on Enter a new PIN after a mismatch, without answering', async () => {
        render(<CreatePinDialog />);
        await createAndConfirm('135790', '111111');
        await waitFor(() => expect(screen.getByTestId('pin-error')).toBeInTheDocument());

        fireEvent.click(screen.getByTestId('pin-create-secondary'));

        await waitFor(() => expect(screen.getByText('security.pin.explainer')).toBeInTheDocument());
        expect(pinResponses()).toHaveLength(0);
    });

    it('shows completion only once the backend confirms the answered prompt', async () => {
        render(<CreatePinDialog />);
        await createAndConfirm('135790', '135790');
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeEnabled());
        fireEvent.click(screen.getByTestId('pin-create-submit'));

        await waitFor(() => expect(emit).toHaveBeenCalledWith('pin-dialog-response', { id: 5, pin: '135790' }));
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeDisabled());
        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();
        // Going back now would let the user retype a PIN the backend is no longer listening for.
        expect(screen.getByTestId('pin-create-secondary')).toBeDisabled();

        act(() => handlePinLocked(true));
        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();

        act(() => useSecurityStore.setState({ pinCreatedPromptId: 4 }));
        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();
        expect(screen.getByTestId('pin-create-submit')).toBeDisabled();

        act(() => useSecurityStore.setState({ pinCreatedPromptId: 5 }));
        expect(screen.getByText('common.all-done')).toBeInTheDocument();
    });

    it('closes when the backend gives up on a prompt it already answered', async () => {
        render(<CreatePinDialog />);
        await createAndConfirm('135790', '135790');
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeEnabled());
        fireEvent.click(screen.getByTestId('pin-create-submit'));
        await waitFor(() => expect(screen.getByTestId('pin-create-submit')).toBeDisabled());

        act(() => closePinPrompt(5));
        expect(useSecurityStore.getState().modal).toBeNull();
        expect(screen.queryByText('common.all-done')).not.toBeInTheDocument();
    });
});
