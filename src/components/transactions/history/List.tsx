import { useCallback, useEffect, useState, useRef, useMemo } from 'react';
import { invoke } from '@tauri-apps/api/core';

import { useTranslation } from 'react-i18next';
import { VList, VListHandle } from 'virtua';

import { useWalletStore } from '@app/store';

import { EmptyText, ListItemWrapper, ListMask, ListWrapper } from './List.styles.ts';
import {
    handleWalletTransactionsFound,
    hasUnfinishedBridgePayments,
    refreshUnfinishedBridgeTransactions,
    setSelectedTransactionId,
} from '@app/store/actions/walletStoreActions.ts';
import { DisplayedTransaction, TransactionDisplayStatus, TransactionSource } from '@app/types/app-status.ts';
import { HistoryListItem } from './transactionHistoryItem/HistoryItem.tsx';
import { PlaceholderItem } from './transactionHistoryItem/HistoryItem.styles.ts';
import { useStalledTransactions } from '@app/hooks/wallet/useStalledTransactions.ts';

// How often the history re-reads the bridge status of wraps that have not finished.
const BRIDGE_STATUS_REFRESH_MS = 60 * 1000;

interface ListProps {
    setIsScrolled: (isScrolled: boolean) => void;
    scrolled?: boolean;
}

export function List({ setIsScrolled, scrolled = false }: ListProps) {
    const { t } = useTranslation('wallet');
    const walletTransactionsAll = useWalletStore((s) => s.wallet_transactions);
    const transactionsFilter = useWalletStore((s) => s.transaction_history_filter);
    const walletScanning = useWalletStore((s) => !s.wallet_scanning?.is_initial_scan_complete);
    const walletImporting = useWalletStore((s) => s.is_wallet_importing);
    // Only a pending send can stall, so look again when the pending ones change (a send
    // made, mined or abandoned), not on every scan batch. Not during the initial scan.
    const pendingIds = useMemo(
        () =>
            (walletTransactionsAll ?? [])
                .filter((tx) => tx.status === TransactionDisplayStatus.Pending)
                .map((tx) => tx.id)
                .join(','),
        [walletTransactionsAll]
    );
    const stalled = useStalledTransactions(pendingIds, !walletScanning);
    const stalledIds = useMemo(() => new Set(stalled.map((s) => Number(s.tx_id))), [stalled]);

    // Track seen transaction IDs to show "new" indicator for new transactions
    const [seenTransactionIds, setSeenTransactionIds] = useState<Set<number>>(new Set());
    const isInitialLoad = useRef(true);
    const ref = useRef<VListHandle>(null);

    const walletTransactions = useMemo(() => {
        if (!walletTransactionsAll) return [];

        switch (transactionsFilter) {
            case 'all-activity':
                return walletTransactionsAll;
            case 'rewards':
                return walletTransactionsAll.filter((tx) => tx.source === TransactionSource.Coinbase);
            case 'transactions':
                return walletTransactionsAll.filter((tx) => tx.source !== TransactionSource.Coinbase);
            default:
                return walletTransactionsAll;
        }
    }, [walletTransactionsAll, transactionsFilter]);

    // The backend pushes history as it is found; a page that mounts later (reload,
    // late webview) asks for what it missed. The list remounts whenever the sidebar hides it,
    // so only the first mount of a session fetches - a clear/import resets the flag.
    useEffect(() => {
        if (useWalletStore.getState().wallet_transactions_loaded) return;
        invoke<DisplayedTransaction[]>('get_wallet_transaction_history')
            .then((transactions) => {
                useWalletStore.setState({ wallet_transactions_loaded: true });
                return handleWalletTransactionsFound(transactions);
            })
            .catch((e) => console.warn('Could not load wallet history:', e));
    }, []);

    // A wrap's status is read when its payment is seen and changes on the bridge later, with no
    // wallet event to re-read it: poll while any payment to the bridge has not finished.
    useEffect(() => {
        const interval = setInterval(() => {
            if (hasUnfinishedBridgePayments()) {
                refreshUnfinishedBridgeTransactions().catch((e) =>
                    console.warn('Could not refresh bridge transaction status:', e)
                );
            }
        }, BRIDGE_STATUS_REFRESH_MS);
        return () => clearInterval(interval);
    }, []);

    // Mark all transactions as seen on initial load (so they don't show as "new")
    useEffect(() => {
        if (isInitialLoad.current && walletTransactions && walletTransactions.length > 0) {
            const initialIds = new Set(walletTransactions.map((tx) => tx.id));
            setSeenTransactionIds(initialIds);
            isInitialLoad.current = false;
        }
    }, [walletTransactions]);

    // Mark new transactions as seen after 30 seconds
    useEffect(() => {
        if (!walletTransactions || isInitialLoad.current) return;
        const newTransactionIds = walletTransactions.filter((tx) => !seenTransactionIds.has(tx.id)).map((tx) => tx.id);
        if (newTransactionIds.length === 0) return;
        const timer = setTimeout(() => {
            setSeenTransactionIds((prev) => {
                const updated = new Set(prev);
                newTransactionIds.forEach((id) => updated.add(id));
                return updated;
            });
        }, 30000); // 30 seconds
        return () => clearTimeout(timer);
    }, [walletTransactions, seenTransactionIds]);

    const handleDetailsChange = useCallback((transaction: DisplayedTransaction) => {
        setSelectedTransactionId(transaction.id);
    }, []);

    // Calculate how many placeholder items we need to add
    const transactionsCount = walletTransactions?.length || 0;
    const placeholdersNeeded = Math.max(0, 2 - transactionsCount);

    // Keep the empty state hidden while a scan or import may still produce transactions.
    const isEmpty = !walletScanning && !walletImporting && !walletTransactionsAll?.length;
    const emptyMarkup = isEmpty ? <EmptyText data-testid="tx-list-empty">{t('empty-tx')}</EmptyText> : null;

    return (
        <ListWrapper>
            {scrolled && <ListMask />}
            {emptyMarkup}
            <ListItemWrapper>
                <VList
                    ref={ref}
                    bufferSize={4}
                    itemSize={48}
                    style={{ height: '100%', width: '100%' }}
                    onScroll={(offset) => {
                        if (!ref.current) return;
                        setIsScrolled(offset > 1);
                    }}
                >
                    {walletTransactions?.map((tx, i) => {
                        const isNewTransaction = !seenTransactionIds.has(tx.id);
                        return (
                            <HistoryListItem
                                transaction={tx}
                                key={tx.id}
                                index={i}
                                itemIsNew={isNewTransaction}
                                isStalled={stalledIds.has(tx.id) && tx.status === TransactionDisplayStatus.Pending}
                                setDetailsItem={handleDetailsChange}
                            />
                        );
                    })}
                </VList>
                {/* fill the list with placeholders if there are less than 4 entries */}
                {Array.from({ length: placeholdersNeeded }).map((_, index) => (
                    <PlaceholderItem key={`placeholder-${index}`} />
                ))}
            </ListItemWrapper>
            <ListMask $bottom />
        </ListWrapper>
    );
}
