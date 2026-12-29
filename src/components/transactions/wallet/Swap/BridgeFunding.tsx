import { useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { open } from '@tauri-apps/plugin-shell';
import { Button } from '@app/components/elements/buttons/Button';
import TransactionModal from '@app/components/TransactionModal/TransactionModal';
import { useMiningStore } from '@app/store/useMiningStore';
import { Network } from '@app/utils/network';
import { BackButton, FundingNote, FundingRow } from './Swap.styles';

// Fixed mainnet markets only. No account data or iframe messages are used to construct the URL.
const markets = [
    { network: 'Ethereum', assets: ['USDC', 'USDT'] },
    { network: 'Base', assets: ['ETH', 'USDC'] },
    { network: 'Arbitrum', assets: ['ETH', 'USDC'] },
    { network: 'Optimism', assets: ['ETH', 'USDC'] },
] as const;

export function BridgeFunding() {
    const mainnet = useMiningStore((state) => state.network === Network.MainNet);
    // Unmount the dialog when the user leaves mainnet, including during an OS handoff.
    return mainnet ? <FundingPicker /> : null;
}

function FundingPicker() {
    const { t } = useTranslation('wallet');
    const pending = useRef<symbol | null>(null);
    const [show, setShow] = useState(false);
    const [opening, setOpening] = useState(false);
    const [failed, setFailed] = useState(false);

    function close() {
        pending.current = null;
        setOpening(false);
        setShow(false);
    }

    async function review(source: (typeof markets)[number], asset: (typeof markets)[number]['assets'][number]) {
        if (pending.current || !source.assets.some((token) => token === asset)) return;
        const launch = Symbol();
        pending.current = launch;
        setOpening(true);
        setFailed(false);
        try {
            const path =
                source.network === 'Ethereum'
                    ? `swap/ethereum/${asset.toLowerCase()}/eth/#swap-workspace`
                    : `bridge/${source.network.toLowerCase()}/${asset.toLowerCase()}/ethereum/eth/`;
            await open(`https://www.bitpont.com/${path}`);
            if (pending.current === launch) close();
        } catch {
            if (pending.current === launch) {
                pending.current = null;
                setOpening(false);
                setFailed(true);
            }
        }
    }

    return (
        <>
            <BackButton
                type="button"
                aria-haspopup="dialog"
                onClick={() => {
                    setFailed(false);
                    setShow(true);
                }}
            >
                {t('swap.bridge-eth')}
            </BackButton>
            <TransactionModal show={show} handleClose={close} title={t('swap.bridge-title')}>
                <FundingNote>{t('swap.bridge-description')}</FundingNote>
                <FundingNote>{t('swap.bridge-review')}</FundingNote>
                {markets.map((source) => (
                    <FundingRow key={source.network}>
                        <strong>{source.network}</strong>
                        {source.assets.map((asset) => (
                            <Button
                                key={asset}
                                variant="outlined"
                                type="button"
                                size="small"
                                aria-label={`${source.network} ${asset} → Ethereum ETH`}
                                disabled={opening}
                                onClick={() => review(source, asset)}
                            >
                                {asset} ↗
                            </Button>
                        ))}
                    </FundingRow>
                ))}
                {failed && <FundingNote role="alert">{t('swap.bridge-error')}</FundingNote>}
            </TransactionModal>
        </>
    );
}
