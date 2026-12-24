import { describe, it, expect, vi } from 'vitest';
import { Profiler } from 'react';
import { act, render, screen } from '@app/test/test-utils';
import { useWalletStore, updateWalletScanningProgress } from '@app/store/useWalletStore';
import type { DisplayedTransaction } from '@app/types/app-status';
import WalletSidebarContent from './WalletSidebarContent';

vi.mock('@app/store', async () => ({ useWalletStore: (await import('@app/store/useWalletStore')).useWalletStore }));
vi.mock('./receive/Receive', () => ({ Receive: () => null }));
vi.mock('@app/components/TransactionModal/TransactionModal.tsx', () => ({ default: () => null }));
vi.mock('@app/components/transactions/send/SendModal.tsx', () => ({ default: () => null }));
vi.mock('../wallet/sidebarWallet/wallet.tsx', () => ({ default: () => null }));
vi.mock('@app/components/wallet/sidebarWallet/swap.tsx', () => ({ default: () => null }));
vi.mock('@app/store/actions/walletStoreActions.ts', () => ({ setSelectedTransactionId: vi.fn() }));
vi.mock('@app/components/transactions/history/transactionDetails/TransactionDetails.tsx', () => ({
    TransactionDetails: ({ transaction }: { transaction: DisplayedTransaction }) => (
        <output>{transaction.amount}</output>
    ),
}));

describe('wallet selected transaction render cost', () => {
    it('test_scan_progress_does_not_search_but_id_and_list_changes_update_details', () => {
        const transactions = [
            { id: 0, amount: 10 },
            { id: 2, amount: 20 },
        ] as DisplayedTransaction[];
        const find = vi.spyOn(transactions, 'find');
        useWalletStore.setState({ wallet_transactions: transactions, selectedTransactionId: 0 });
        const commit = vi.fn();
        render(
            <Profiler id="wallet" onRender={commit}>
                <WalletSidebarContent />
            </Profiler>
        );
        expect(screen.getByText('10')).toBeInTheDocument();
        find.mockClear();
        act(() =>
            updateWalletScanningProgress({
                scanned_height: 1,
                total_height: 10,
                progress: 10,
                is_initial_scan_complete: false,
            })
        );
        expect(find).not.toHaveBeenCalled();
        act(() => useWalletStore.setState({ selectedTransactionId: 2 }));
        expect(screen.getByText('20')).toBeInTheDocument();
        commit.mockClear();
        act(() => useWalletStore.setState({ wallet_transactions: [transactions[1]] }));
        expect(commit).not.toHaveBeenCalled();
        act(() => useWalletStore.setState({ wallet_transactions: [{ id: 2, amount: 30 }] as DisplayedTransaction[] }));
        expect(screen.getByText('30')).toBeInTheDocument();
        act(() => useWalletStore.setState({ selectedTransactionId: null }));
        expect(screen.queryByRole('status')).not.toBeInTheDocument();
        commit.mockClear();
        act(() => useWalletStore.setState({ wallet_transactions: [] }));
        expect(commit).not.toHaveBeenCalled();
    });
});
