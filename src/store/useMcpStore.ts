import { create } from 'zustand';
import { addToast } from '@app/components/ToastStack/useToastStore';
import type { L2TransferVisibility, SpendKind, TransactionOrigin } from '@app/types/events-payloads.ts';

export interface McpAuditEntry {
    timestamp: string;
    tool_name: string;
    tier: string;
    status: 'Started' | 'Success' | 'Error' | 'Denied' | 'RateLimited';
    duration_ms?: number;
    client_info?: string;
    details?: string;
}

export interface McpPendingTransaction {
    request_id: string;
    /** Defaults to `send`; `burn` means `destination` is the L2 claim public key. */
    kind?: SpendKind;
    /** Recipient address for a send, L2 claim public key for a burn. */
    destination: string;
    amount_micro_minotari: number;
    amount_display: string;
    /** Defaults to `mcp`; `app` or `tapplet` means that send command asked for approval. */
    origin?: TransactionOrigin;
    payment_id?: string | null;
    /** The destination address replaced the typed message with its own payment id. */
    payment_id_overridden?: boolean;

    /** For an abandon: the user accepted that it has no change output to recognise it by. */
    accept_unreconcilable?: boolean;
    /** For an abandon: it is a burn to L2. */
    is_burn?: boolean;

    fee_micro_minotari?: number | null;
    l2_visibility?: L2TransferVisibility | null;
}

export type McpTxStatus = 'reviewing' | 'processing' | 'completed';

export type McpServerError = { kind: 'port_in_use' | 'start_failed'; port: number } | { kind: 'configuration' };

interface McpStoreState {
    serverRunning: boolean;
    serverPort: number | null;
    serverError: McpServerError | null;
    auditEntries: McpAuditEntry[];
    pendingTransaction: McpPendingTransaction | null;
    mcpTxStatus: McpTxStatus;
}

const initialState: McpStoreState = {
    serverRunning: false,
    serverPort: null,
    serverError: null,
    auditEntries: [],
    pendingTransaction: null,
    mcpTxStatus: 'reviewing',
};

export const useMcpStore = create<McpStoreState>()(() => ({
    ...initialState,
}));

// Every status update replaces the error: a stop (e.g. token revoke) clears it, a failed bind sets it.
export const setMcpServerStatus = (running: boolean, port: number | null, error: McpServerError | null = null) => {
    useMcpStore.setState({ serverRunning: running, serverPort: port, serverError: error });
};

export const setMcpServerError = (error: unknown) => {
    if (error === null) {
        useMcpStore.setState({ serverError: null });
    } else if (
        typeof error === 'object' &&
        'kind' in error &&
        (error.kind === 'port_in_use' || error.kind === 'start_failed') &&
        'port' in error &&
        typeof error.port === 'number'
    ) {
        useMcpStore.setState({ serverError: { kind: error.kind, port: error.port } });
    } else {
        useMcpStore.setState({ serverError: { kind: 'configuration' } });
    }
};

export const addMcpAuditEntry = (entry: McpAuditEntry) => {
    useMcpStore.setState((state) => ({
        auditEntries: [entry, ...state.auditEntries].slice(0, 500),
    }));
};

export const setMcpPendingTransaction = (transaction: McpPendingTransaction | null) => {
    useMcpStore.setState({ pendingTransaction: transaction, mcpTxStatus: transaction ? 'reviewing' : 'reviewing' });
};

export const setMcpTxStatus = (status: McpTxStatus) => {
    useMcpStore.setState({ mcpTxStatus: status });
};

let lastHandledRequestId: string | null = null;

export const handleMcpTransactionResult = (payload: { request_id: string; success: boolean; error?: string }) => {
    if (payload.request_id === lastHandledRequestId) return;
    lastHandledRequestId = payload.request_id;

    // Only the MCP tool reports results this way; app-origin sends are followed through
    // by the send modal that started them.
    if (!payload.request_id.startsWith('mcp_tx_')) return;

    const isCurrent = useMcpStore.getState().pendingTransaction?.request_id === payload.request_id;
    if (payload.success) {
        if (isCurrent) setMcpTxStatus('completed');
        addToast({ title: 'MCP Transaction Sent', type: 'success' });
    } else {
        if (isCurrent) setMcpPendingTransaction(null);
        addToast({ title: 'MCP Transaction Failed', type: 'error' });
    }
};
