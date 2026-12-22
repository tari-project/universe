import { useSecurityStore, useWalletStore } from '@app/store';
import {
    LeftTextGroup,
    SecureIcon,
    SecureWalletWarningButton,
    StepsDot,
    StepsDots,
    StepsText,
    StepsWrapper,
    Wrapper,
} from './styles';
import { AnimatePresence } from 'motion/react';
import { useTranslation } from 'react-i18next';
import { useSetupStore } from '@app/store/useSetupStore';
import { setupStoreSelectors } from '@app/store/selectors/setupStoreSelectors';
import { invoke } from '@tauri-apps/api/core';

interface Props {
    $isScrolled: boolean;
    isExchangeMiner: boolean;
}

export default function SecureWalletWarning({ $isScrolled, isExchangeMiner }: Props) {
    const { t } = useTranslation('staged-security');
    const setModal = useSecurityStore((s) => s.setModal);
    const pinLocked = useWalletStore((s) => s.is_pin_locked);
    const seedBackedUp = useWalletStore((s) => s.is_seed_backed_up);
    const walletModuleInitialized = useSetupStore(setupStoreSelectors.isWalletModuleInitialized);

    if (!walletModuleInitialized) {
        // Don't show anything until the wallet module is initialized
        return null;
    }

    if (pinLocked === undefined) {
        // Don't flash the "set a PIN" warning until the backend has reported
        // whether a PIN is set at all (#3518).
        return null;
    }

    const handleClick = () => {
        if (!isExchangeMiner) {
            setModal('intro');
            return;
        }
        // The backend opens the dialog with a prompt id, so the answer reaches it.
        invoke('create_pin').catch((error) => {
            console.error('Failed to create PIN:', error);
        });
    };

    const isHidden = isExchangeMiner ? pinLocked : seedBackedUp && pinLocked;

    return !isHidden ? (
        <AnimatePresence>
            {!$isScrolled && (
                <Wrapper
                    initial={{ opacity: 0, height: 'auto' }}
                    animate={{ opacity: 1, height: 'auto' }}
                    exit={{ opacity: 0, height: 0 }}
                >
                    <SecureWalletWarningButton onClick={handleClick}>
                        <LeftTextGroup>
                            <SecureIcon aria-hidden="true">❗</SecureIcon> {t('warning.title')}
                        </LeftTextGroup>
                        {!isExchangeMiner && (
                            <StepsWrapper>
                                <StepsText>{t('warning.steps')}</StepsText>
                                <StepsDots>
                                    <StepsDot $isActive={seedBackedUp} />
                                    <StepsDot $isActive={pinLocked} />
                                </StepsDots>
                            </StepsWrapper>
                        )}
                    </SecureWalletWarningButton>
                </Wrapper>
            )}
        </AnimatePresence>
    ) : null;
}
