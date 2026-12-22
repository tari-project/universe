/**
 * @vitest-environment jsdom
 */
import { describe, it, expect, vi, afterEach, type Mock } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { FormProvider, useForm } from 'react-hook-form';
import { render, screen, fireEvent, waitFor, act } from '@app/test/test-utils';
import { useWalletStore } from '@app/store/useWalletStore';
import type { SendInputs } from './types';
import { SendForm } from './SendForm';

// react-i18next hands components a stable t; the shared setup mock makes a new one per render, which
// keeps re-running SendForm's address effect (it depends on t) and never lets the form go idle.
vi.mock('react-i18next', () => {
    const t = (key: string) => key;
    return { useTranslation: () => ({ t }) };
});

function Form() {
    const methods = useForm<SendInputs>({ defaultValues: { address: '', amount: undefined } });
    return (
        <FormProvider {...methods}>
            <SendForm />
        </FormProvider>
    );
}

const invokeMock = vi.mocked(invoke) as unknown as Mock<
    (command: string, args?: Record<string, unknown>) => Promise<unknown>
>;

const amountValidations = () =>
    invokeMock.mock.calls.filter(([command]) => command === 'validate_minotari_amount').map(([, args]) => args?.amount);

// A 5 XTM wallet: validate_minotari_amount rejects anything above 5, the address always verifies.
function mockWallet(
    validate = async (amount: string) => {
        if (Number(amount) > 5) throw new Error('insufficient balance');
    }
) {
    useWalletStore.setState((s) => ({
        account_balance: { total: 5_000_000, available: 5_000_000, locked: 0, unconfirmed: 0 },
        wallet_scanning: { ...s.wallet_scanning, is_initial_scan_complete: true },
    }));
    invokeMock.mockImplementation(async (command, args) => {
        if (command === 'validate_minotari_amount') {
            return validate(args?.amount as string);
        }
        if (command === 'get_max_sendable_amount') {
            return 3_000_000;
        }
        return [];
    });
}

function deferred() {
    let resolve!: () => void;
    let reject!: (e: Error) => void;
    const promise = new Promise<void>((res, rej) => {
        resolve = res;
        reject = rej;
    });
    return { promise, resolve, reject };
}

// Settles a validation and lets the form's whole await chain run before asserting.
async function finish(settle: () => void) {
    await act(async () => {
        settle();
        await new Promise((resolve) => setTimeout(resolve, 0));
    });
}

async function renderWithValidAddress() {
    render(<Form />);
    const cta = screen.getByTestId('send-review-button');
    fireEvent.change(screen.getByTestId('send-input-address'), { target: { value: 'f4validaddress' } });
    await waitFor(() => expect(cta).toBeEnabled());
    const amount = screen.getByTestId('send-input-amount') as HTMLInputElement;
    amount.focus();
    return { cta, amount };
}

describe('SendForm', () => {
    afterEach(() => {
        invokeMock.mockReset();
        invokeMock.mockResolvedValue([]);
    });

    it('test_amount_typing_over_balance_disables_cta_on_change', async () => {
        mockWallet();
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '999' } });

        expect(cta).toBeDisabled();
    });

    it('test_amount_typing_over_balance_shows_error_after_debounce_without_blur', async () => {
        mockWallet();
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '999' } });

        expect(await screen.findByText('send.error-invalid-amount')).toBeInTheDocument();
        expect(amount).toHaveFocus();
        expect(cta).toBeDisabled();
        expect(amountValidations()).toEqual(['999']);
    });

    it('test_amount_typing_valid_amount_enables_cta_once_validated_without_blur', async () => {
        mockWallet();
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '2' } });

        expect(cta).toBeDisabled();
        await waitFor(() => expect(cta).toBeEnabled());
        expect(amount).toHaveFocus();
        expect(amountValidations()).toEqual(['2']);
        expect(screen.queryByText('send.error-invalid-amount')).not.toBeInTheDocument();
    });

    it('test_amount_stale_run_superseded_by_typing_leaves_error_and_pending_alone', async () => {
        const runs: Record<string, ReturnType<typeof deferred>> = {};
        mockWallet(async (amount) => {
            runs[amount] = deferred();
            return runs[amount].promise;
        });
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '9' } });
        await waitFor(() => expect(amountValidations()).toEqual(['9']));
        fireEvent.change(amount, { target: { value: '2' } });
        await waitFor(() => expect(amountValidations()).toEqual(['9', '2']));

        // The over-balance result for 9 lands after the run for 2 started: it must not show an error.
        await finish(() => runs['9'].reject(new Error('insufficient balance')));
        expect(screen.queryByText('send.error-invalid-amount')).not.toBeInTheDocument();
        expect(cta).toBeDisabled();

        await finish(() => runs['2'].resolve());
        expect(cta).toBeEnabled();
        expect(screen.queryByText('send.error-invalid-amount')).not.toBeInTheDocument();
    });

    it('test_amount_stale_run_superseded_by_blur_never_enables_cta_early', async () => {
        const runs: ReturnType<typeof deferred>[] = [];
        mockWallet(async () => {
            const run = deferred();
            runs.push(run);
            return run.promise;
        });
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '2' } });
        await waitFor(() => expect(amountValidations()).toEqual(['2']));
        fireEvent.blur(amount);
        expect(amountValidations()).toEqual(['2', '2']);

        // The debounced run for the same value finishes first; the blur run is still in flight.
        await finish(() => runs[0].resolve());
        expect(cta).toBeDisabled();

        await finish(() => runs[1].resolve());
        expect(cta).toBeEnabled();
    });

    it('test_amount_blur_validates_immediately', async () => {
        mockWallet();
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '999' } });
        expect(cta).toBeDisabled();
        fireEvent.blur(amount);

        // No debounce wait: blur starts validation synchronously.
        expect(amountValidations()).toEqual(['999']);
        expect(await screen.findByText('send.error-invalid-amount')).toBeInTheDocument();
        expect(cta).toBeDisabled();
    });

    it('test_amount_max_button_validates_immediately_and_settles_form', async () => {
        mockWallet();
        const { cta, amount } = await renderWithValidAddress();

        fireEvent.change(amount, { target: { value: '9' } });
        expect(cta).toBeDisabled();
        fireEvent.click(screen.getByText('send.max'));

        // Settles well inside the 350 ms debounce, and the typed 9 is never validated.
        await waitFor(() => expect(cta).toBeEnabled(), { timeout: 300 });
        expect(amount).toHaveValue('3');
        expect(amountValidations()).toEqual(['3']);
        expect(screen.queryByText('send.error-invalid-amount')).not.toBeInTheDocument();
    });

    it('says so when the max amount cannot be worked out', async () => {
        useWalletStore.setState((s) => ({
            wallet_scanning: { ...s.wallet_scanning, is_initial_scan_complete: true },
        }));
        const invokeMock = vi.mocked(invoke) as unknown as Mock<(command: string) => Promise<unknown>>;
        invokeMock.mockImplementation(async (command) => {
            if (command === 'get_max_sendable_amount') {
                throw 'No wallet account found';
            }
            return [];
        });
        render(<Form />);

        fireEvent.click(screen.getByText('send.max'));

        expect(await screen.findByText('send.error-max-unavailable')).toBeInTheDocument();
        invokeMock.mockResolvedValue([]);
    });
});
