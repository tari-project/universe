import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { open } from '@tauri-apps/plugin-shell';
import { Button } from '@app/components/elements/buttons/Button';
import TransactionModal from '@app/components/TransactionModal/TransactionModal';
import { useMiningStore } from '@app/store/useMiningStore';
import { Network } from '@app/utils/network';
import { BackButton, FundingNote, FundingRow } from './Swap.styles';

// Fixed mainnet markets only. No account data or iframe messages are used to construct the URL.
const sources = ['Base', 'Arbitrum', 'Optimism'] as const;
const assets = ['ETH', 'USDC'] as const;

export function BridgeFunding() {
    const { t } = useTranslation('wallet');
    const mainnet = useMiningStore((state) => state.network === Network.MainNet);
    const [show, setShow] = useState(false);
    const [opening, setOpening] = useState(false);
    const [failed, setFailed] = useState(false);

    if (!mainnet) return null;

    async function review(source: (typeof sources)[number], asset: (typeof assets)[number]) {
        setOpening(true);
        setFailed(false);
        try {
            await open(`https://www.bitpont.com/bridge/${source.toLowerCase()}/${asset.toLowerCase()}/ethereum/eth/`);
            setShow(false);
        } catch {
            setFailed(true);
        } finally {
            setOpening(false);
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
            <TransactionModal show={show} handleClose={() => setShow(false)} title={t('swap.bridge-title')}>
                <FundingNote>{t('swap.bridge-description')}</FundingNote>
                <FundingNote>{t('swap.bridge-review')}</FundingNote>
                {sources.map((source) => (
                    <FundingRow key={source}>
                        <strong>{source}</strong>
                        {assets.map((asset) => (
                            <Button
                                key={asset}
                                variant="outlined"
                                type="button"
                                size="small"
                                aria-label={`${source} ${asset} → Ethereum ETH`}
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
