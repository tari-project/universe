import { invoke } from '@tauri-apps/api/core';
import { AccountBalance, DisplayedTransaction } from '@app/types/app-status.ts';
import { BackendBridgeTransaction, useWalletStore } from '../useWalletStore';
import { UserTransactionDTO } from '@tari-project/wxtm-bridge-backend-api';
import { enforceMandatoryWalletSecurity, getIsWalletSecured, useSecurityStore } from '../useSecurityStore';
import { setError } from './appStateStoreActions';
import { TxHistoryFilter } from '@app/components/transactions/history/FilterSelect';

import { TariAddressUpdatePayload } from '@app/types/events-payloads';
import { addToast } from '@app/components/ToastStack/useToastStore';
import { t } from 'i18next';
import { startMining, stopMining } from './miningStoreActions';
import { useMiningStore } from '../useMiningStore';

import { queryClient } from '@app/App/queryClient.ts';
import { KEY_EXPLORER } from '@app/hooks/mining/useFetchExplorerData.ts';
import { useMiningPoolsStore } from '@app/store/useMiningPoolsStore.ts';
import { bridgeReference, fetchBridgeTransactionsHistory } from './bridgeApiActions';
import { mergeTransactions } from '@app/store/actions/helpers.ts';
import { deepEqual } from '@app/utils/objectDeepEqual.ts';

export const importSeedWords = async (seedWords: string[]) => {
    useWalletStore.setState((c) => ({
        ...c,
        is_wallet_importing: true,
        wallet_transactions: [],
        wallet_transactions_loaded: false,
        selectedTransactionId: null,
        bridge_transactions: [],
        wallet_scanning: {
            is_initial_scan_complete: false,
            scanned_height: 0,
            total_height: 0,
            progress: 0,
        },
    }));

    const anyMiningInitiated =
        useMiningStore.getState().isCpuMiningInitiated || useMiningStore.getState().isGpuMiningInitiated;

    try {
        if (anyMiningInitiated) {
            await stopMining();
        }
        await invoke('import_seed_words', { seedWords }).then(() => {
            const initialPoolStats = useMiningPoolsStore.getInitialState();
            useMiningPoolsStore.setState({ ...initialPoolStats });
        });

        useWalletStore.setState((c) => ({ ...c, is_wallet_importing: false }));
        addToast({
            title: t('success', { ns: 'airdrop' }),
            text: t('import-seed-success', { ns: 'settings' }),
            type: 'success',
        });
        if (anyMiningInitiated) {
            await startMining();
        }
    } catch (error) {
        const errorMessage = error as unknown as string;
        if (!errorMessage.includes('User canceled the operation') && !errorMessage.includes('PIN entry cancelled')) {
            setError(`Could not import seed words: ${error}`, true);
        }
        useWalletStore.setState((c) => ({ ...c, is_wallet_importing: false }));
    } finally {
        useWalletStore.setState((c) => ({ ...c, is_wallet_importing: false }));
    }
};

export const setExternalTariAddress = async (newAddress: string) => {
    await invoke('set_external_tari_address', { address: newAddress })
        .then(() => {
            console.info('New external Tari address set');
        })
        .catch((e) => {
            console.error('Could not set external tari address', e);
            setError('Could not change external tari address');
        });
};

export const setWalletBalance = async (account_balance: AccountBalance) => {
    const currentBalance = useWalletStore.getState().account_balance;
    const isEqual = deepEqual(currentBalance, account_balance);

    if (isEqual) return;

    useWalletStore.setState({ account_balance });
    enforceMandatoryWalletSecurity();
    await queryClient.invalidateQueries({ queryKey: [KEY_EXPLORER] });
};

export const setIsSwapping = (isSwapping: boolean) => {
    useWalletStore.setState((c) => ({ ...c, is_swapping: isSwapping }));
};
export const setIsWalletLoading = (isLoading: boolean) => {
    useWalletStore.setState((c) => ({ ...c, isLoading }));
};

export const setTxHistoryFilter = (filter: TxHistoryFilter) => {
    useWalletStore.setState((c) => ({ ...c, transaction_history_filter: filter }));
};

export const setSelectedTransactionId = (transactionId: number | null) =>
    useWalletStore.setState((c) => ({ ...c, selectedTransactionId: transactionId }));

export const handleSelectedTariAddressChange = (payload: TariAddressUpdatePayload) => {
    const { tari_address_base58, tari_address_emoji, tari_address_type } = payload;
    useWalletStore.setState((c) => ({
        ...c,
        is_wallet_importing: useWalletStore.getState().is_wallet_importing,
        tari_address_base58,
        tari_address_emoji,
        tari_address_type,
    }));
};

export const setExchangeETHAddress = (ethAddress: string, exchangeId: string) => {
    const newEntry = { [exchangeId]: ethAddress };

    useWalletStore.setState((c) => ({
        ...c,
        exchange_wxtm_addresses: {
            ...c.exchange_wxtm_addresses,
            ...newEntry,
        },
    }));
};

export const handlePinLocked = (is_pin_locked: boolean) => {
    useWalletStore.setState((c) => ({
        ...c,
        is_pin_locked,
    }));
    if (getIsWalletSecured() && useSecurityStore.getState().modal === 'intro') {
        useSecurityStore.setState({ modal: null });
    } else {
        enforceMandatoryWalletSecurity();
    }
};

export const handleSeedBackedUp = (is_seed_backed_up: boolean) => {
    useWalletStore.setState((c) => ({
        ...c,
        is_seed_backed_up,
    }));
    if (getIsWalletSecured() && useSecurityStore.getState().modal === 'intro') {
        useSecurityStore.setState({ modal: null });
    } else {
        enforceMandatoryWalletSecurity();
    }
};

// The bridge listing carries only a reference derived from the wrap's paymentId (the payment's
// message), so each message is mapped to the reference it would be listed under.
const bridgeReferencesOf = async (txs: DisplayedTransaction[]): Promise<Map<string, string>> =>
    new Map(
        await Promise.all(
            txs
                .flatMap(({ message }) => (message ? [message] : []))
                .map(async (m) => [m, await bridgeReference(m)] as const)
        )
    );

// A backend from before references lists the paymentId (the message) itself.
const isBridgeTxFor = (bridgeTx: BackendBridgeTransaction, message: string | null, references: Map<string, string>) => {
    const reference = message ? references.get(message) : undefined;
    if (!reference) return false;
    return bridgeTx.reference
        ? bridgeTx.reference === reference
        : (bridgeTx as { paymentId?: string }).paymentId === message;
};

// SUCCESS and TIMEOUT never change again; every other status (ON_HOLD included) can still move.
export const isFinalBridgeStatus = (status: string | undefined): boolean =>
    status === UserTransactionDTO.status.SUCCESS || status === UserTransactionDTO.status.TIMEOUT;

// Fetch when a payment to the bridge has no known wrap yet, or its known wrap has not finished: the
// stored row was read when the payment was first seen and would otherwise never be read again.
function shouldFetchBridgeItems(
    incomingWalletTransactions: DisplayedTransaction[],
    references: Map<string, string>
): boolean {
    const bridgeWalletTransactions = useWalletStore.getState().bridge_transactions;
    const coldWalletAddress = useWalletStore.getState().cold_wallet_address;

    return incomingWalletTransactions.some((tx) => {
        if (tx.counterparty !== coldWalletAddress) return false;
        const known = bridgeWalletTransactions?.find(
            (bridgeTx) => isBridgeTxFor(bridgeTx, tx.message, references) && Number(bridgeTx.tokenAmount) === tx.amount
        );
        return !known || !isFinalBridgeStatus(known.status);
    });
}

// Copies each matching wrap's status onto its wallet payment.
const attachBridgeDetails = (
    walletTxs: DisplayedTransaction[],
    bridgeTransactions: BackendBridgeTransaction[],
    references: Map<string, string>
): DisplayedTransaction[] => {
    const coldWalletAddress = useWalletStore.getState().cold_wallet_address;
    const processedTransactions: DisplayedTransaction[] = [...walletTxs];
    bridgeTransactions.forEach((bridgeTx) => {
        walletTxs.forEach((walletTx, index) => {
            if (
                isBridgeTxFor(bridgeTx, walletTx.message, references) ||
                (Number(bridgeTx.tokenAmount) === walletTx.amount && walletTx.counterparty === coldWalletAddress)
            ) {
                processedTransactions[index] = {
                    ...walletTx,
                    bridge_transaction_details: {
                        status: bridgeTx.status,
                        transactionHash: bridgeTx.transactionHash,
                        amountAfterFee: bridgeTx.amountAfterFee,
                    },
                };
            }
        });
    });
    return processedTransactions;
};

const solveBridgeTransactionDetails = async (walletTxs: DisplayedTransaction[]): Promise<DisplayedTransaction[]> => {
    const coldWalletAddress = useWalletStore.getState().cold_wallet_address;
    const bridgePayments = walletTxs.filter((tx) => tx.counterparty === coldWalletAddress);
    // Hashing waits on a later task, so other wallet events could overtake this one; most events
    // carry no payment to the bridge, and return without waiting, in order as before.
    if (!bridgePayments.length) return walletTxs;

    const references = await bridgeReferencesOf(bridgePayments);
    if (shouldFetchBridgeItems(walletTxs, references)) {
        const walletAddress = useWalletStore.getState().tari_address_base58;
        const bridgeTransactions = await fetchBridgeTransactionsHistory(walletAddress).catch(() => []);
        return attachBridgeDetails(walletTxs, bridgeTransactions, references);
    }
    return walletTxs;
};

// A payment the bridge has not listed yet is only waited on this long, so a payment to the cold
// wallet that never becomes a wrap does not keep the refresh running.
const UNLISTED_BRIDGE_PAYMENT_WAIT_MS = 24 * 60 * 60 * 1000;

// Wallet payments to the bridge whose wrap has not reached a final status, or recent ones not listed yet.
const unfinishedBridgePayments = (now = Date.now()): DisplayedTransaction[] => {
    const coldWalletAddress = useWalletStore.getState().cold_wallet_address;
    if (!coldWalletAddress) return [];
    return useWalletStore.getState().wallet_transactions.filter((tx) => {
        if (tx.counterparty !== coldWalletAddress) return false;
        const status = tx.bridge_transaction_details?.status;
        if (status) return !isFinalBridgeStatus(status);
        const sentAt = Date.parse(String(tx.blockchain?.timestamp ?? ''));
        return Number.isFinite(sentAt) && now - sentAt < UNLISTED_BRIDGE_PAYMENT_WAIT_MS;
    });
};

export const hasUnfinishedBridgePayments = (): boolean => unfinishedBridgePayments().length > 0;

// A wrap finishes on the bridge long after its wallet payment stops changing, so no wallet event
// arrives to re-read it. Re-reads the bridge history for payments that have not finished and
// updates their status; does nothing when every bridge payment is final.
export const refreshUnfinishedBridgeTransactions = async (): Promise<void> => {
    const pending = unfinishedBridgePayments();
    if (!pending.length) return;
    const references = await bridgeReferencesOf(pending);
    const walletAddress = useWalletStore.getState().tari_address_base58;
    const bridgeTransactions = await fetchBridgeTransactionsHistory(walletAddress).catch(() => []);
    const processed = attachBridgeDetails(pending, bridgeTransactions, references);
    useWalletStore.setState((state) => {
        const newTransactions = mergeTransactions(state.wallet_transactions, processed, false);
        return newTransactions === state.wallet_transactions
            ? state
            : { ...state, wallet_transactions: newTransactions };
    });
};

export const handleWalletTransactionsFound = async (payload: DisplayedTransaction[]) => {
    const processedTransactions = await solveBridgeTransactionDetails(payload);

    useWalletStore.setState((state) => {
        const newTransactions = mergeTransactions(state.wallet_transactions, processedTransactions, true);
        if (newTransactions === state.wallet_transactions) {
            return state;
        }
        return {
            ...state,
            wallet_transactions: newTransactions,
        };
    });
};

export const handleWalletTransactionUpdated = async (payload: DisplayedTransaction) => {
    const processedTransactions = await solveBridgeTransactionDetails([payload]);
    useWalletStore.setState((state) => {
        const newTransactions = mergeTransactions(state.wallet_transactions, processedTransactions, false);
        if (newTransactions === state.wallet_transactions) {
            return state;
        }
        return {
            ...state,
            wallet_transactions: newTransactions,
        };
    });
};

export const handleWalletTransactionsCleared = () => {
    useWalletStore.setState((c) => ({
        ...c,
        wallet_transactions: [],
        wallet_transactions_loaded: false,
        selectedTransactionId: null,
    }));
};
