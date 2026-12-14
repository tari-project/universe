/**
 * @vitest-environment jsdom
 */
import { describe, it, expect, vi, type Mock } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { FormProvider, useForm } from 'react-hook-form';
import { render, screen, fireEvent, waitFor } from '@app/test/test-utils';
import { useWalletStore } from '@app/store/useWalletStore';
import type { SendInputs } from './types';
import { SendForm } from './SendForm';

function Form() {
    const methods = useForm<SendInputs>({ defaultValues: { address: '', amount: undefined } });
    return (
        <FormProvider {...methods}>
            <SendForm />
        </FormProvider>
    );
}

describe('SendForm', () => {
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

    describe('amount', () => {
        function mockInvoke(isAmountValid: (amount: string) => boolean) {
            const invokeMock = vi.mocked(invoke) as unknown as Mock<
                (command: string, args?: Record<string, unknown>) => Promise<unknown>
            >;
            invokeMock.mockImplementation(async (command, args) => {
                if (command === 'validate_minotari_amount' && !isAmountValid(String(args?.amount))) {
                    throw 'Insufficient balance';
                }
                return [];
            });
            return invokeMock;
        }

        async function typeAmount(container: HTMLElement, amount: string) {
            const address = container.querySelector<HTMLInputElement>('input[name="address"]');
            const amountInput = container.querySelector<HTMLInputElement>('input[name="amount"]');
            if (!address || !amountInput) throw new Error('send inputs not rendered');
            fireEvent.change(address, { target: { value: 'valid-address' } });
            await waitFor(() => expect(amountInput).toBeEnabled());
            fireEvent.change(amountInput, { target: { value: amount } });
            return amountInput;
        }

        it('flags an over-balance amount and keeps the CTA disabled without leaving the field', async () => {
            const invokeMock = mockInvoke((amount) => Number(amount) <= 5);
            const { container } = render(<Form />);

            await typeAmount(container, '999');

            expect(screen.getByTestId('send-review-button')).toBeDisabled();
            expect(await screen.findByText('send.error-invalid-amount')).toBeInTheDocument();
            expect(screen.getByTestId('send-review-button')).toBeDisabled();
            invokeMock.mockResolvedValue([]);
        });

        it('enables the CTA once a typed amount validates', async () => {
            const invokeMock = mockInvoke((amount) => Number(amount) <= 5);
            const { container } = render(<Form />);

            await typeAmount(container, '2');

            expect(screen.getByTestId('send-review-button')).toBeDisabled();
            await waitFor(() => expect(screen.getByTestId('send-review-button')).toBeEnabled());
            expect(screen.queryByText('send.error-invalid-amount')).not.toBeInTheDocument();
            invokeMock.mockResolvedValue([]);
        });
    });
});
