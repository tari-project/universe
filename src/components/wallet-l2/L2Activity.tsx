import { useEffect, useState } from 'react';
import { AnimatePresence } from 'motion/react';
import { invoke } from '@tauri-apps/api/core';
import { Button } from '@app/components/elements/buttons/Button.tsx';
import { Typography } from '@app/components/elements/Typography.tsx';
import { useTranslation } from 'react-i18next';
import { useUIStore } from '@app/store/useUIStore.ts';
import { useL2WalletStore } from '@app/store/useL2WalletStore.ts';
import { useIsL2PreLaunch } from '@app/hooks/wallet/useIsL2PreLaunch.ts';
import type { L2Account, L2BalanceChange, L2Burn } from '@app/types/events-payloads.ts';
import { formatNumber, FormatPreset } from '@app/utils';
import { addToast } from '@app/components/ToastStack/useToastStore.tsx';
import TransactionModal from '@app/components/TransactionModal/TransactionModal.tsx';
import { StatusList } from '@app/components/transactions/components/StatusList/StatusList.tsx';
import { formatEffectiveDate } from '@app/components/transactions/history/helpers.ts';
import { EmptyText, ListItemWrapper, ListWrapper } from '@app/components/transactions/history/List.styles.ts';
import {
    BlockInfoWrapper,
    ButtonWrapper,
    Chip,
    HoverWrapper,
    Content,
    ContentWrapper,
    CurrencyText,
    ItemWrapper,
    PlaceholderItem,
    TimeWrapper,
    TitleWrapper,
    ValueChangeWrapper,
    ValueWrapper,
} from '@app/components/transactions/history/transactionHistoryItem/HistoryItem.styles.ts';
import { Wrapper as DetailsWrapper } from '@app/components/transactions/history/transactionDetails/styles.ts';
import { AbandonStalled } from '@app/components/transactions/history/transactionDetails/AbandonStalled.tsx';
import { useStalledTransactions } from '@app/hooks/wallet/useStalledTransactions.ts';
import { saveBurnProof } from '@app/components/transactions/burn/saveBurnProof.ts';
import { BottomWrapper } from '@app/components/transactions/send/Send.styles.ts';

// The backend sends unix seconds; formatEffectiveDate wants an ISO string.
const date = (seconds: number) => formatEffectiveDate(new Date(seconds * 1000).toISOString());
// Same preset choice as the L1 transaction details.
const detail = (value: number) =>
    `${formatNumber(value, value.toString().length > 5 ? FormatPreset.XTM_LONG : FormatPreset.XTM_DECIMALS)} TARI`;

type Row = { change: L2BalanceChange; burn?: never } | { burn: L2Burn; change?: never };
const rowTime = (row: Row) => (row.change ?? row.burn).timestamp;

// History and burns in one feed, newest first. `filter` is the FilterSelect value.
// Like the L1 list: the label floats over a couple of placeholder rows, so it sits inside the list, not over the card.
function EmptyLabel() {
    const { t } = useTranslation('wallet');
    return <EmptyText data-testid="l2-history-empty">{t('l2.empty')}</EmptyText>;
}

const EmptyPlaceholders = () => (
    <>
        <PlaceholderItem />
        <PlaceholderItem />
    </>
);

/** Without an account (before launch) only burns show: they live on L1 and on disk, so they need no L2 connection. */
export default function L2Activity({ account, filter }: { account?: L2Account; filter: string }) {
    const { t } = useTranslation('wallet');
    const preLaunch = useIsL2PreLaunch();
    // Every state update replaces the accounts, including the one sent for a new burn,
    // so this also refetches before launch, when there is no account to follow.
    const accounts = useL2WalletStore((s) => s.accounts);
    const hideBalance = useUIStore((s) => s.hideWalletBalance);
    const [selectedId, setSelectedId] = useState<number | null>(null);
    const [selectedBurnId, setSelectedBurnId] = useState<string | null>(null);
    const [burns, setBurns] = useState<L2Burn[]>([]);
    const [claiming, setClaiming] = useState<string | null>(null);
    const [abandonId, setAbandonId] = useState<string | null>(null);
    // Only an unmined burn can stall: look again when those change.
    const stalled = useStalledTransactions(
        burns
            .filter((b) => b.status === 'pending')
            .map((b) => b.commitment)
            .join(',')
    );

    // Every L2 state update hands us a new account, including the one sent when a claim
    // is accepted and its burn moves to claimed, so the list follows the state.
    useEffect(() => {
        let ignore = false;
        invoke<L2Burn[]>('l2_claimable_burns')
            .then((list) => {
                if (!ignore) setBurns(list ?? []);
            })
            .catch((e) => console.warn('Could not load L2 burns:', e));
        return () => {
            ignore = true;
        };
    }, [account, accounts]);

    async function claim(commitment: string) {
        setClaiming(commitment);
        try {
            await invoke('l2_claim_burn', { commitment });
            addToast({ title: t('l2.claim.submitted'), type: 'success' });
        } catch (e) {
            addToast({ title: t('l2.claim.failed'), text: String(e), type: 'error' });
        } finally {
            setClaiming(null);
        }
    }

    async function backup(proofFile: string) {
        try {
            if (await saveBurnProof(proofFile)) {
                addToast({ title: t('burn.backup-saved'), type: 'success' });
            }
        } catch (error) {
            addToast({ title: t('burn.backup-failed'), text: String(error), type: 'error' });
        }
    }

    const rows: Row[] = [
        ...(filter === 'l2.filter.waiting-claims' ? [] : (account?.history ?? []).map((change) => ({ change }))),
        ...(filter === 'transactions' ? [] : burns.filter((b) => b.status !== 'claimed').map((burn) => ({ burn }))),
    ].sort((a, b) => rowTime(b) - rowTime(a));

    const xtr = (value: number) =>
        hideBalance ? '***' : formatNumber(Math.abs(value), FormatPreset.XTM_COMPACT).toLowerCase();
    const selected = account?.history.find((change) => change.id === selectedId);
    const selectedBurn = burns.find((burn) => burn.commitment === selectedBurnId);
    const selectedProofFile = selectedBurn?.proof_file;
    const tx = selected?.transaction_id
        ? account?.transactions.find((transaction) => transaction.id === selected.transaction_id)
        : undefined;

    return (
        <ListWrapper>
            {!rows.length && <EmptyLabel />}
            <ListItemWrapper>
                {rows.map(({ change, burn }) =>
                    burn ? (
                        <L2BurnRow
                            key={burn.commitment}
                            burn={burn}
                            amount={xtr(burn.amount)}
                            claiming={claiming}
                            preLaunch={preLaunch}
                            onClaim={() => claim(burn.commitment)}
                            onBackup={() => burn.proof_file && backup(burn.proof_file)}
                            onDetails={() => setSelectedBurnId(burn.commitment)}
                            stalledId={
                                burn.status === 'pending'
                                    ? stalled.find((s) => s.burn_commitment === burn.commitment)?.tx_id
                                    : undefined
                            }
                            onAbandon={setAbandonId}
                        />
                    ) : (
                        <L2HistoryRow key={change.id} onDetails={() => setSelectedId(change.id)}>
                            <ContentWrapper onClick={() => setSelectedId(change.id)}>
                                <Content>
                                    <BlockInfoWrapper>
                                        <TitleWrapper>{t(`l2.source.${change.source}`)}</TitleWrapper>
                                        <TimeWrapper variant="p">{date(change.timestamp)}</TimeWrapper>
                                    </BlockInfoWrapper>
                                </Content>
                                <Content>
                                    <ValueWrapper>
                                        {!hideBalance && (
                                            <ValueChangeWrapper $isPositiveValue={change.amount >= 0}>
                                                {change.amount >= 0 ? `+` : `-`}
                                            </ValueChangeWrapper>
                                        )}
                                        {xtr(change.amount)}
                                        <CurrencyText>{`TARI`}</CurrencyText>
                                    </ValueWrapper>
                                </Content>
                            </ContentWrapper>
                        </L2HistoryRow>
                    )
                )}
                {!rows.length && <EmptyPlaceholders />}
            </ListItemWrapper>

            <TransactionModal show={abandonId !== null} title={t('abandon.cta')} handleClose={() => setAbandonId(null)}>
                {abandonId && (
                    <DetailsWrapper>
                        <AbandonStalled key={abandonId} stalledId={abandonId} isBurn />
                    </DetailsWrapper>
                )}
            </TransactionModal>

            <TransactionModal
                show={Boolean(selectedBurn)}
                title={t('burn.details-title')}
                handleClose={() => setSelectedBurnId(null)}
            >
                {selectedBurn && (
                    <DetailsWrapper>
                        <StatusList
                            entries={[
                                { label: t('l2.details.amount'), value: `${xtr(selectedBurn.amount)} TARI` },
                                { label: t('l2.claim.commitment'), value: selectedBurn.commitment },
                                { label: t('burn.claim-public-key'), value: selectedBurn.claim_public_key },
                            ]}
                        />
                        {selectedProofFile && (
                            <BottomWrapper>
                                <Typography variant="p" style={{ fontSize: 12, margin: '12px 0 4px' }}>
                                    {t('burn.backup-detail')}
                                </Typography>
                                <Button
                                    type="button"
                                    fluid
                                    size="medium"
                                    variant="outlined"
                                    onClick={() => backup(selectedProofFile)}
                                    data-testid="l2-save-proof-button"
                                >
                                    {t('burn.backup-button')}
                                </Button>
                            </BottomWrapper>
                        )}
                    </DetailsWrapper>
                )}
            </TransactionModal>

            <TransactionModal
                show={Boolean(selected)}
                title={t('history.transaction-details')}
                handleClose={() => setSelectedId(null)}
            >
                {selected && (
                    <DetailsWrapper>
                        <StatusList
                            entries={[
                                {
                                    label: t('l2.details.amount'),
                                    value: `${selected.amount < 0 ? '-' : '+'}${detail(Math.abs(selected.amount))}`,
                                },
                                { label: t('l2.details.source'), value: t(`l2.source.${selected.source}`) },
                                {
                                    label: t('details.direction'),
                                    value: selected.amount < 0 ? t('common:sent') : t('common:received'),
                                },
                                { label: t('l2.details.date'), value: date(selected.timestamp) },
                                { label: t('l2.details.transaction-id'), value: selected.transaction_id },
                                // A history row only exists once the L2 has applied the change, so a
                                // movement this wallet never submitted is already settled.
                                {
                                    label: t('l2.details.status'),
                                    value: selected.transaction_id == null ? t('details.status-confirmed') : tx?.status,
                                },
                                { label: t('l2.details.fee'), value: tx?.fee != null ? detail(tx.fee) : null },
                                { label: t('l2.details.invalid-reason'), value: tx?.invalid_reason },
                            ]}
                        />
                    </DetailsWrapper>
                )}
            </TransactionModal>
        </ListWrapper>
    );
}

interface L2BurnRowProps {
    burn: L2Burn;
    amount: string;
    claiming: string | null;
    /** Before launch a mined burn can't be claimed yet, so it says so instead of offering Claim. */
    preLaunch: boolean;
    onClaim: () => void;
    onBackup: () => void;
    onDetails: () => void;
    /** Set when the network keeps refusing the burn; it can then be abandoned. */
    stalledId?: string;
    onAbandon: (stalledId: string) => void;
}

// A burn row: a Pending chip until it's mined, a checking status until the L1 node says
// where it was mined, a Waiting chip until the L2 has imported that block, then the Claim
// button. Without the L2 height the button shows, so nothing gets stuck.
function L2BurnRow({
    burn,
    amount,
    claiming,
    preLaunch,
    onClaim,
    onBackup,
    onDetails,
    stalledId,
    onAbandon,
}: L2BurnRowProps) {
    const { t } = useTranslation('wallet');
    const [hovering, setHovering] = useState(false);
    const stats = useL2WalletStore((s) => s.networkStats);
    const blocksToWait = burn.mined_height === null || !stats ? 0 : Math.max(0, burn.mined_height - stats.block_height);
    const mined = burn.status === 'claimable' && preLaunch;
    const waiting = burn.status === 'claimable' && !preLaunch && blocksToWait > 0;
    const checking = burn.status === 'claimable' && !preLaunch && burn.mined_height === null;

    let status = t('l2.claim.ready');
    if (burn.status === 'pending') status = t('l2.claim.pending');
    else if (burn.status === 'abandoned') status = t('l2.claim.abandoned');
    else if (burn.status === 'foreign') status = t('l2.claim.foreign');
    else if (mined) status = t('l2.claim.after-launch');
    else if (checking) status = t('l2.claim.checking');
    else if (waiting && stats) {
        const minutes = Math.ceil((blocksToWait * stats.block_target_secs) / 60);
        status = t('l2.claim.claimable-in', {
            count: blocksToWait,
            time:
                minutes < 60
                    ? t('l2.claim.wait-minutes', { count: minutes })
                    : t('l2.claim.wait-hours', { count: Math.round(minutes / 60) }),
        });
    }
    let chip = '';
    if (stalledId) chip = t('abandon.chip');
    else if (burn.status === 'pending') chip = t('l2.claim.chip-pending');
    else if (burn.status === 'abandoned') chip = t('l2.claim.chip-abandoned');
    else if (waiting) chip = t('l2.claim.chip-waiting');

    return (
        <ItemWrapper
            style={{ minHeight: 48 }}
            title={burn.commitment}
            data-testid="l2-claim-row"
            onMouseEnter={() => setHovering(true)}
            onMouseLeave={() => setHovering(false)}
        >
            <ContentWrapper>
                <Content>
                    <BlockInfoWrapper
                        as="button"
                        type="button"
                        onClick={onDetails}
                        aria-label={t('burn.details-title')}
                        style={{
                            padding: 0,
                            border: 0,
                            background: 'transparent',
                            textAlign: 'left',
                            cursor: 'pointer',
                        }}
                    >
                        <TitleWrapper>{t('tabs.burn')}</TitleWrapper>
                        <TimeWrapper variant="span" data-testid="l2-claim-status">
                            {status}
                        </TimeWrapper>
                    </BlockInfoWrapper>
                </Content>
                <Content>
                    {chip && (
                        <Chip data-testid="l2-claim-chip">
                            <span>{chip}</span>
                        </Chip>
                    )}
                    <ValueWrapper style={{ minWidth: 94 }} data-testid="l2-burn-value">
                        {hovering && burn.proof_file ? (
                            <Button
                                size="smaller"
                                variant="outlined"
                                onClick={onBackup}
                                data-testid="l2-save-proof-button"
                            >
                                {t('burn.backup-button')}
                            </Button>
                        ) : (
                            <>
                                {amount}
                                <CurrencyText>{`TARI`}</CurrencyText>
                            </>
                        )}
                    </ValueWrapper>
                    {stalledId && (
                        <Button
                            size="smaller"
                            variant="black"
                            onClick={() => onAbandon(stalledId)}
                            data-testid="l2-burn-abandon"
                        >
                            {t('abandon.cta')}
                        </Button>
                    )}
                    {burn.status === 'claimable' && !mined && !waiting && !checking && (
                        <Button
                            size="smaller"
                            variant="black"
                            disabled={claiming !== null}
                            onClick={onClaim}
                            data-testid="l2-claim-button"
                        >
                            {claiming === burn.commitment ? t('l2.claim.claiming') : t('l2.claim.cta')}
                        </Button>
                    )}
                </Content>
            </ContentWrapper>
        </ItemWrapper>
    );
}
// A history row with the same hover-to-reveal View details button as the L1 rows.
function L2HistoryRow({ onDetails, children }: { onDetails: () => void; children: React.ReactNode }) {
    const { t } = useTranslation('wallet');
    const [hovering, setHovering] = useState(false);
    return (
        <ItemWrapper
            style={{ height: 48 }}
            data-testid="l2-history-row"
            onMouseEnter={() => setHovering(true)}
            onMouseLeave={() => setHovering(false)}
        >
            <AnimatePresence>
                {hovering && (
                    <HoverWrapper initial={{ opacity: 0 }} animate={{ opacity: 1 }} exit={{ opacity: 0 }}>
                        <ButtonWrapper
                            initial={{ opacity: 0, x: 5 }}
                            animate={{ opacity: 1, x: 0 }}
                            exit={{ opacity: 0, x: 5 }}
                        >
                            <Button
                                size="smaller"
                                variant="outlined"
                                data-testid="l2-row-details"
                                onClick={(e) => {
                                    e.stopPropagation();
                                    onDetails();
                                }}
                            >
                                {t('history.view-details')}
                            </Button>
                        </ButtonWrapper>
                    </HoverWrapper>
                )}
            </AnimatePresence>
            {children}
        </ItemWrapper>
    );
}
