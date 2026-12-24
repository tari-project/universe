import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { invoke } from '@tauri-apps/api/core';
import { useMcpStore, setMcpPendingTransaction, setMcpTxStatus } from '@app/store/useMcpStore';
import TransactionModal from '@app/components/TransactionModal/TransactionModal';
import { SendReview } from '@app/components/transactions/send/SendReview/SendReview';
import { StyledForm, Wrapper } from '@app/components/transactions/send/Send.styles';
import { Typography } from '@app/components/elements/Typography';
import { Button } from '@app/components/elements/buttons/Button';
import { TransactionContextSummary } from '@app/components/transactions/send/TransactionContextSummary';

const TIMEOUT_SECS = 120;
function noop() {
    // unused - SendReview requires setStatus but MCP controls status externally
}

export default function McpTransactionDialog() {
    const { t } = useTranslation(['wallet', 'settings'], { useSuspense: false });
    const pending = useMcpStore((s) => s.pendingTransaction);
    const mcpTxStatus = useMcpStore((s) => s.mcpTxStatus);
    const [countdown, setCountdown] = useState(TIMEOUT_SECS);
    const [submittingId, setSubmittingId] = useState<string | null>(null);
    const requestId = pending?.request_id;
    const submitting = submittingId === requestId;
    const disabled = submitting || countdown === 0;

    // An `app` or `tapplet` origin means the send command itself asked the backend to confirm,
    // because no PIN is configured. Whoever started the send owns the progress/result UI,
    // so this dialog is a plain approve/deny prompt in that case.
    const isAppOrigin = pending?.origin === 'app' || pending?.origin === 'tapplet';

    const respondingRequest = useRef<string | null>(null);
    const remainingMs = useRef<(() => number) | null>(null);
    const reviewing = isAppOrigin || mcpTxStatus === 'reviewing';
    const handleClose = useCallback(() => {
        if (useMcpStore.getState().pendingTransaction?.request_id === requestId) {
            setMcpPendingTransaction(null);
        }
    }, [requestId]);

    const handleDeny = useCallback(async () => {
        if (!requestId || useMcpStore.getState().pendingTransaction?.request_id !== requestId) return;
        if (respondingRequest.current === requestId) return;
        respondingRequest.current = requestId;
        setSubmittingId(requestId);
        try {
            await invoke('mcp_transaction_dialog_response', { requestId, approved: false });
        } catch {
            console.error('Failed to deny transaction');
        }
        handleClose();
    }, [requestId, handleClose]);

    useLayoutEffect(() => {
        if (!requestId || !reviewing) return;
        setCountdown(TIMEOUT_SECS);
        // Count sleep time without letting a clock rollback extend the backend's timeout.
        const wallStart = Date.now();
        const start = performance.now();
        const timeLeft = () => TIMEOUT_SECS * 1000 - Math.max(Date.now() - wallStart, performance.now() - start);
        remainingMs.current = timeLeft;
        const interval = setInterval(() => {
            const remaining = Math.max(0, Math.ceil(timeLeft() / 1000));
            setCountdown(remaining);
            if (remaining === 0) {
                clearInterval(interval);
                void handleDeny();
            }
        }, 1000);
        return () => {
            clearInterval(interval);
            remainingMs.current = null;
        };
    }, [requestId, handleDeny, reviewing]);

    const handleFormSubmit = async (e: React.FormEvent) => {
        e.preventDefault();
        if (!reviewing || !requestId || useMcpStore.getState().pendingTransaction?.request_id !== requestId) return;
        if (respondingRequest.current === requestId) return;
        if (!remainingMs.current || remainingMs.current() <= 0) return handleDeny();
        respondingRequest.current = requestId;
        setSubmittingId(requestId);
        try {
            await invoke('mcp_transaction_dialog_response', { requestId, approved: true });
            if (useMcpStore.getState().pendingTransaction?.request_id !== requestId) return;
            if (isAppOrigin) {
                setMcpPendingTransaction(null);
            } else if (useMcpStore.getState().mcpTxStatus === 'reviewing') {
                setMcpTxStatus('processing');
            }
        } catch {
            if (respondingRequest.current === requestId) {
                respondingRequest.current = null;
                if (remainingMs.current && remainingMs.current() <= 0) void handleDeny();
            }
            console.error('Failed to approve transaction');
        } finally {
            setSubmittingId((id) => (id === requestId ? null : id));
        }
    };

    if (!pending) return null;

    // Convert micro minotari to XTM for SendReview (it expects XTM and multiplies by 1_000_000)
    const amountXtm = pending.amount_micro_minotari / 1_000_000;

    const getTitle = () => {
        if (!reviewing) return undefined;
        if (pending.origin === 'tapplet') return t('wallet:security.pin.approve-tapplet-send');
        return isAppOrigin ? t('wallet:send.confirm-title') : t('wallet:send.review-title');
    };

    return (
        <TransactionModal
            show
            title={getTitle()}
            handleClose={!reviewing || countdown === 0 ? handleClose : undefined}
            handleBack={reviewing && !disabled ? handleDeny : undefined}
        >
            <Wrapper $isLoading={submitting}>
                <StyledForm key={requestId} onSubmit={handleFormSubmit}>
                    {reviewing && (
                        <Typography
                            variant="p"
                            style={{ opacity: 0.5, fontSize: 11, textAlign: 'center' }}
                            data-testid="mcp-tx-countdown"
                        >
                            {t('settings:mcp.transaction-dialog.remaining', { countdown })}
                        </Typography>
                    )}
                    {isAppOrigin ? (
                        <>
                            <TransactionContextSummary
                                kind={pending.kind}
                                amountMicroMinotari={pending.amount_micro_minotari}
                                destination={pending.destination}
                                visibility={pending.l2_visibility}
                                paymentId={pending.payment_id}
                                paymentIdOverridden={pending.payment_id_overridden}
                                feeMicroMinotari={pending.fee_micro_minotari}
                                subtitle={t('wallet:send.confirm-subtitle')}
                                abandon={pending}
                            />
                            <Button
                                type="submit"
                                fluid
                                size="xlarge"
                                variant="green"
                                disabled={disabled}
                                data-testid="app-tx-confirm-button"
                            >
                                {t('wallet:send.cta-confirm')}
                            </Button>
                        </>
                    ) : (
                        <fieldset disabled={reviewing && disabled} style={{ display: 'contents' }}>
                            <SendReview
                                status={mcpTxStatus}
                                setStatus={noop}
                                amount={amountXtm}
                                address={pending.destination}
                                message={pending.payment_id ?? undefined}
                                paymentIdOverridden={pending.payment_id_overridden}
                                feeMicroMinotari={pending.fee_micro_minotari}
                                handleClose={handleClose}
                            />
                        </fieldset>
                    )}
                </StyledForm>
            </Wrapper>
        </TransactionModal>
    );
}
