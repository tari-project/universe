import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { AnimatePresence } from 'motion/react';
import { CopySVG } from '@app/assets/icons/copy';
import { useCopyToClipboard } from '@app/hooks/helpers/useCopyToClipboard.ts';
import { useWalletStore } from '@app/store';
import { truncateMiddle } from '@app/utils';
import { FloatingPortal, offset, useFloating, useHover, useInteractions } from '@floating-ui/react';
import { AddressTooltip, AddressTooltipPosition, ActionButton } from './styles.ts';

export default function ActionCopyAddress() {
    const { t } = useTranslation('wallet');

    const [showAdress, setShowAddress] = useState(false);
    const { copyToClipboard, isCopied } = useCopyToClipboard();
    const tariWalletAddress = useWalletStore((state) => state.tari_address_base58);
    const displayAddress = truncateMiddle(tariWalletAddress, 5);

    const { refs, context, floatingStyles } = useFloating({
        open: showAdress,
        onOpenChange: setShowAddress,
        placement: 'right',
        strategy: 'fixed',
        middleware: [offset({ mainAxis: 10 })],
    });

    function handleCopyClick(event: React.MouseEvent) {
        copyToClipboard(tariWalletAddress);
        event.stopPropagation();
    }

    const hover = useHover(context, {
        enabled: !!tariWalletAddress,
        move: !showAdress,
    });

    const { getFloatingProps } = useInteractions([hover]);

    return tariWalletAddress ? (
        <>
            <AnimatePresence>
                {showAdress && (
                    // Portalled so the open L2 wallet panel, a later stacking context, can't cover it.
                    <FloatingPortal>
                        <AddressTooltipPosition
                            ref={refs.setFloating}
                            {...getFloatingProps()}
                            style={floatingStyles}
                            data-testid="wallet-copy-address-tooltip"
                        >
                            <AddressTooltip
                                initial={{ opacity: 0, x: 10 }}
                                animate={{ opacity: 1, x: 0 }}
                                exit={{ opacity: 0, x: 10 }}
                            >
                                {!isCopied ? displayAddress : t('receive.copy-address-success')}
                            </AddressTooltip>
                        </AddressTooltipPosition>
                    </FloatingPortal>
                )}
            </AnimatePresence>
            <ActionButton
                ref={refs.setReference}
                onClick={handleCopyClick}
                disabled={!tariWalletAddress}
                data-testid="wallet-copy-address"
            >
                <CopySVG />
            </ActionButton>
        </>
    ) : null;
}
