import { ChangeEvent, useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';

import { useFormContext } from 'react-hook-form';

import { Button } from '@app/components/elements/buttons/Button.tsx';
import { TariOutlineSVG } from '@app/assets/icons/tari-outline.tsx';

import type { InputName, SendInputs } from './types.ts';
import { FormField } from './FormField.tsx';

import { BottomWrapper, FormFieldsWrapper, MiniButton } from './Send.styles';

import useDebouncedValue from '@app/hooks/helpers/useDebounce.ts';
import { useWalletStore } from '@app/store/useWalletStore.ts';
import { useValidateTariAddress } from '@app/hooks/wallet/useValidate.ts';

interface Props {
    isBack?: boolean;
    hasReviewStep?: boolean;
}

export function SendForm({ isBack, hasReviewStep = true }: Props) {
    const { t } = useTranslation('wallet');
    const { validateAddress, validateAmount, validationErrorMessage } = useValidateTariAddress();
    const [address, setAddress] = useState('');
    const debouncedAddress = useDebouncedValue(address, 350);
    const [isAddressEmpty, setIsAddressEmpty] = useState(true);
    const [isAddressValid, setIsAddressValid] = useState(false);
    // The amount typed since the last validation, until that validation settles. The CTA stays
    // disabled meanwhile, so an over-balance amount can't look sendable while the field has focus.
    const [pendingAmount, setPendingAmount] = useState<string | null>(null);
    const debouncedPendingAmount = useDebouncedValue(pendingAmount, 350);
    const amountValidationRef = useRef(0);
    const accountBalance = useWalletStore((s) => s.account_balance);
    const availableBalance = accountBalance?.available;
    const numericAvailableBalance = Number(Math.floor((availableBalance || 0) / 1_000_000).toFixed(2));
    const isInitialWalletScanning = useWalletStore((s) => !s.wallet_scanning?.is_initial_scan_complete);

    const { control, formState, setError, setValue, clearErrors, getValues } = useFormContext<SendInputs>();
    const { isSubmitting, errors } = formState;
    const isAmountValid = !errors.amount;

    const isValid = isAddressValid && isAmountValid && pendingAmount === null;

    useEffect(() => {
        if (debouncedAddress?.length === 0) {
            setIsAddressValid(false);
            return;
        }
        validateAddress(debouncedAddress).then((isValid) => {
            if (isValid) {
                clearErrors('address');
                setIsAddressValid(true);
            } else {
                setError('address', { message: t('send.error-invalid-address') });
                setIsAddressValid(false);
            }
        });
    }, [clearErrors, debouncedAddress, setError, t, validateAddress]);

    useEffect(() => {
        const address = getValues().address;
        setIsAddressEmpty(address.length === 0);
        void validateAddress(address);
        if (address.length === 0) {
            setIsAddressValid(false);
        } else {
            setAddress(address);
        }
    }, [getValues, validateAddress]);

    function handleChange(e: ChangeEvent<HTMLInputElement>, name: InputName) {
        const value = e.target.value;
        setValue(name, value, { shouldValidate: true });
        clearErrors(name);
    }

    function handleAddressChange(e: ChangeEvent<HTMLInputElement>, name: InputName) {
        const value = e.target.value.replace(/\s/g, '');
        setAddress(value);
        setValue(name, value, { shouldValidate: true });
        setIsAddressEmpty(value.length === 0);
    }

    const handleAddressBlur = async () => {
        const address = getValues().address;
        await validateAddress(address);
    };

    const validateAmountField = useCallback(async () => {
        const validation = ++amountValidationRef.current;
        const isCurrent = () => validation === amountValidationRef.current;
        const amount = getValues().amount;
        if (amount) {
            const amountTrimmed = amount.toString().trim();

            if (amountTrimmed.length === 0) return;

            if (Number(amount) === 0) {
                console.error('Error in validateAmount: value is invalid: ', amount);
                setError('amount', { message: t('send.error-invalid-amount') });
                return;
            }

            if (Number(availableBalance) <= 0) {
                console.error('Error in validateAmount: no available balance');
                setError('amount', { message: t('send.error-invalid-amount') });
            }

            const isValid = await validateAmount(amountTrimmed);
            if (!isCurrent()) return;
            if (isValid) {
                clearErrors('amount');
            } else {
                console.error('Error in validateAmount:', validationErrorMessage);
                setError('amount', { message: t('send.error-invalid-amount') });
            }
        }
    }, [availableBalance, clearErrors, getValues, setError, t, validateAmount, validationErrorMessage]);

    const handleAmountBlur = async () => {
        const amount = getValues().amount;
        await validateAmountField();
        setPendingAmount((pending) => (pending === String(amount ?? '') ? null : pending));
    };

    function handleAmountChange(e: ChangeEvent<HTMLInputElement>, name: InputName) {
        const value = e.target.value;
        setValue(name, value, { shouldValidate: true });
        setPendingAmount(value.trim().length > 0 ? value : null);
    }

    useEffect(() => {
        if (debouncedPendingAmount === null) return;
        void validateAmountField().then(() => {
            setPendingAmount((pending) => (pending === debouncedPendingAmount ? null : pending));
        });
    }, [debouncedPendingAmount, validateAmountField]);

    return (
        <>
            <FormFieldsWrapper>
                <FormField
                    control={control}
                    name="address"
                    handleChange={handleAddressChange}
                    onBlur={handleAddressBlur}
                    required
                    autoFocus={!isBack}
                    truncateOnBlur
                    isValid={isAddressValid}
                    errorText={errors.address?.message}
                />

                <FormField
                    control={control}
                    name="amount"
                    handleChange={handleAmountChange}
                    onBlur={handleAmountBlur}
                    required
                    icon={<TariOutlineSVG />}
                    disabled={isAddressEmpty}
                    autoFocus={isBack}
                    secondaryField={
                        <FormField
                            control={control}
                            name="message"
                            handleChange={handleChange}
                            disabled={isAddressEmpty}
                            isSecondary={true}
                        />
                    }
                    secondaryText={
                        !isInitialWalletScanning ? `${t('send.max-available')} ${numericAvailableBalance} XTM` : ''
                    }
                    miniButton={
                        <>
                            {!isInitialWalletScanning && (
                                <MiniButton
                                    variant="outlined"
                                    size="xs"
                                    color="grey"
                                    backgroundColor="transparent"
                                    type="button"
                                    onClick={async (e) => {
                                        e.preventDefault();
                                        e.stopPropagation();
                                        // The balance less the fee and the change output every send keeps.
                                        let maxSendable: number;
                                        try {
                                            maxSendable = await invoke('get_max_sendable_amount', {
                                                address: getValues().address,
                                                paymentId: getValues().message,
                                            });
                                        } catch (error) {
                                            console.error('Could not get the max sendable amount:', error);
                                            setError('amount', { message: t('send.error-max-unavailable') });
                                            return;
                                        }
                                        setValue('amount', maxSendable / 1_000_000, {
                                            shouldValidate: true,
                                        });
                                        await handleAmountBlur();
                                    }}
                                >
                                    {t('send.max')}
                                </MiniButton>
                            )}
                        </>
                    }
                />
            </FormFieldsWrapper>
            <BottomWrapper>
                <Button
                    disabled={isSubmitting || !isValid}
                    type="submit"
                    fluid
                    variant="green"
                    size="xlarge"
                    data-testid="send-review-button"
                >
                    {t(hasReviewStep ? 'send.cta-review' : 'send.cta-send')}
                </Button>
            </BottomWrapper>
        </>
    );
}
