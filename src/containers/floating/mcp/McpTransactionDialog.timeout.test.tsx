import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { StrictMode } from 'react';
import { act, render, fireEvent, screen } from '@testing-library/react';
vi.mock('@app/components/TransactionModal/TransactionModal', () => ({
    default: ({
        children,
        handleClose,
        handleBack,
    }: {
        children: React.ReactNode;
        handleClose?: () => void;
        handleBack?: () => void;
    }) => (
        <div>
            {handleBack && <button onClick={handleBack}>Back</button>}
            {handleClose && <button onClick={handleClose}>Close</button>}
            {children}
        </div>
    ),
}));
vi.mock('@app/components/transactions/send/SendReview/SendReview', () => ({
    SendReview: () => <button type="submit">Confirm</button>,
}));
vi.mock('@app/components/transactions/send/Send.styles', () => ({
    Wrapper: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
    StyledForm: 'form',
}));
vi.mock('@app/components/transactions/send/TransactionContextSummary', () => ({
    TransactionContextSummary: () => null,
}));
vi.mock('@app/components/elements/buttons/Button', () => ({
    Button: ({ children, disabled }: React.ButtonHTMLAttributes<HTMLButtonElement>) => (
        <button type="submit" disabled={disabled}>
            {children}
        </button>
    ),
}));
vi.mock('@app/components/elements/Typography', () => ({ Typography: 'span' }));
import { invoke } from '@tauri-apps/api/core';
import { handleMcpTransactionResult, useMcpStore, setMcpPendingTransaction } from '@app/store/useMcpStore';
import { useToastStore } from '@app/components/ToastStack/useToastStore';
import McpTransactionDialog from './McpTransactionDialog';
const pending = (request_id: string) => ({
    request_id,
    destination: 'address',
    amount_micro_minotari: 1,
    amount_display: '1',
});
function deferResponse() {
    let resolve!: () => void;
    let reject!: (error: Error) => void;
    vi.mocked(invoke).mockReturnValueOnce(
        new Promise<void>((res, rej) => {
            resolve = res;
            reject = rej;
        })
    );
    return { resolve, reject };
}
beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(invoke).mockReset().mockResolvedValue(undefined);
    setMcpPendingTransaction(pending('first'));
});
afterEach(() => {
    setMcpPendingTransaction(null);
    vi.useRealTimers();
});
it('test_mcp_strictmode_timeout_denies_once_and_next_gets_full_countdown', async () => {
    render(<McpTransactionDialog />, { wrapper: StrictMode });
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('mcp_transaction_dialog_response', { requestId: 'first', approved: false });
    act(() => setMcpPendingTransaction(pending('second')));
    expect(screen.getByRole('button', { name: 'Back' })).toBeEnabled();
    await act(async () => vi.advanceTimersByTimeAsync(119000));
    expect(invoke).toHaveBeenCalledTimes(1);
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(invoke).toHaveBeenCalledTimes(2);
});
it('does not carry a focused confirmation control into a replacement review', () => {
    render(<McpTransactionDialog />);
    const confirm = screen.getByRole('button', { name: 'Confirm' });
    confirm.focus();
    act(() => setMcpPendingTransaction(pending('second')));
    expect(screen.getByRole('button', { name: 'Confirm' })).not.toHaveFocus();
    fireEvent.click(confirm);
    expect(invoke).not.toHaveBeenCalled();
});

it('test_mcp_old_response_cannot_clear_new_request', async () => {
    const { resolve } = deferResponse();
    render(<McpTransactionDialog />, { wrapper: StrictMode });
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    act(() => setMcpPendingTransaction(pending('second')));
    await act(async () => resolve());
    expect(useMcpStore.getState().pendingTransaction?.request_id).toBe('second');
    await act(async () => vi.advanceTimersByTimeAsync(119000));
    expect(invoke).toHaveBeenCalledTimes(1);
});
it('keeps the active review deadline when unrelated MCP results arrive', async () => {
    setMcpPendingTransaction(pending('mcp_tx_active'));
    render(<McpTransactionDialog />, { wrapper: StrictMode });
    await act(async () => vi.advanceTimersByTimeAsync(60000));
    act(() => {
        handleMcpTransactionResult({ request_id: 'mcp_tx_older_success', success: true });
        handleMcpTransactionResult({ request_id: 'mcp_tx_older_failure', success: false });
    });
    expect(useMcpStore.getState().pendingTransaction?.request_id).toBe('mcp_tx_active');
    expect(useMcpStore.getState().mcpTxStatus).toBe('reviewing');
    await act(async () => vi.advanceTimersByTimeAsync(59000));
    expect(invoke).not.toHaveBeenCalled();
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('mcp_transaction_dialog_response', {
        requestId: 'mcp_tx_active',
        approved: false,
    });
});
it('applies results for the active MCP request', () => {
    setMcpPendingTransaction(pending('mcp_tx_matching_success'));
    act(() => handleMcpTransactionResult({ request_id: 'mcp_tx_matching_success', success: true }));
    expect(useMcpStore.getState().mcpTxStatus).toBe('completed');
    setMcpPendingTransaction(pending('mcp_tx_matching_failure'));
    act(() => handleMcpTransactionResult({ request_id: 'mcp_tx_matching_failure', success: false }));
    expect(useMcpStore.getState().pendingTransaction).toBeNull();
});
it('test_mcp_unmount_cancels_timeout', async () => {
    const view = render(<McpTransactionDialog />, { wrapper: StrictMode });
    view.unmount();
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    expect(invoke).not.toHaveBeenCalled();
});

it('test_mcp_approved_request_stops_timeout_and_stale_approval_cannot_change_next', async () => {
    const { resolve } = deferResponse();
    render(<McpTransactionDialog />, { wrapper: StrictMode });
    fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    expect(invoke).toHaveBeenCalledTimes(1);
    act(() => setMcpPendingTransaction(pending('second')));
    await act(async () => resolve());
    expect(useMcpStore.getState().mcpTxStatus).toBe('reviewing');
});

it('allows dismissal of a stalled approval only after timeout without sending a second response', async () => {
    deferResponse();
    render(<McpTransactionDialog />);
    fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));
    expect(screen.getByRole('button', { name: 'Confirm' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Back' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Close' })).toBeNull();
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(useMcpStore.getState().pendingTransaction).toBeNull();
    expect(invoke).toHaveBeenCalledTimes(1);
});

it('denies once when an approval fails after the deadline', async () => {
    const { reject } = deferResponse();
    render(<McpTransactionDialog />);
    fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    expect(invoke).toHaveBeenCalledTimes(1);
    await act(async () => {
        reject(new Error('approval failed'));
    });
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith('mcp_transaction_dialog_response', { requestId: 'first', approved: false });
    expect(useMcpStore.getState().pendingTransaction).toBeNull();
});

it('does not extend the review when the system clock moves backwards', async () => {
    render(<McpTransactionDialog />);
    vi.setSystemTime(Date.now() - 3600000);
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('mcp_transaction_dialog_response', { requestId: 'first', approved: false });
});

it('denies a submit at the deadline even before the next timer tick', async () => {
    render(<McpTransactionDialog />);
    vi.setSystemTime(Date.now() + 120000);
    await act(async () => {
        fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));
    });
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('mcp_transaction_dialog_response', { requestId: 'first', approved: false });
});

it('stops the deadline after approval while the transaction is processing', async () => {
    render(<McpTransactionDialog />);
    await act(async () => {
        fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));
    });
    expect(useMcpStore.getState().mcpTxStatus).toBe('processing');
    expect(vi.getTimerCount()).toBe(0);
    await act(async () => vi.advanceTimersByTimeAsync(120000));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith('mcp_transaction_dialog_response', { requestId: 'first', approved: true });
});

it('allows retry after an early app approval failure and closes on success', async () => {
    setMcpPendingTransaction({ ...pending('app'), origin: 'app' });
    vi.mocked(invoke).mockRejectedValueOnce(new Error('busy'));
    render(<McpTransactionDialog />);
    const confirm = screen.getByRole('button', { name: 'wallet:send.cta-confirm' });
    await act(async () => {
        fireEvent.click(confirm);
    });
    expect(confirm).toBeEnabled();
    await act(async () => {
        fireEvent.click(confirm);
    });
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith('mcp_transaction_dialog_response', { requestId: 'app', approved: true });
    expect(useMcpStore.getState().pendingTransaction).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
});

it('keeps transaction error details out of logs and toasts', async ({ onTestFinished }) => {
    const secret = 'fixture-private-payment-id';
    const log = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    onTestFinished(log.mockRestore);
    vi.mocked(invoke).mockRejectedValue(new Error(secret));
    render(<McpTransactionDialog />);
    await act(async () => {
        fireEvent.click(screen.getByRole('button', { name: 'Confirm' }));
    });
    await act(async () => {
        fireEvent.click(screen.getByRole('button', { name: 'Back' }));
    });
    handleMcpTransactionResult({ request_id: 'mcp_tx_private', success: false, error: secret });
    expect(log.mock.calls.flat().map(String).join(' ')).not.toContain(secret);
    const { toasts } = useToastStore.getState();
    expect(toasts[toasts.length - 1]?.type).toBe('error');
    expect(JSON.stringify(toasts)).not.toContain(secret);
});

it('disables confirmation while a denial is pending', async () => {
    const { resolve } = deferResponse();
    render(<McpTransactionDialog />);
    fireEvent.click(screen.getByRole('button', { name: 'Back' }));
    expect(screen.getByRole('button', { name: 'Confirm' })).toBeDisabled();
    expect(screen.queryByRole('button', { name: 'Back' })).toBeNull();
    await act(async () => resolve());
    expect(useMcpStore.getState().pendingTransaction).toBeNull();
});
