import React, { useState, useEffect, useRef } from 'react';
import { ClipboardIcon, ClipboardText, Container, ContentContainer, TextContainer, Title } from './styles';
import { useTranslation } from 'react-i18next';
import { readClipboardText } from '@app/utils/clipboard';
import { useValidateTariAddress } from '@app/hooks/wallet/useValidate.ts';

export interface ClipboardViewerProps {
    handlePaste: (text: string) => void;
}

export const ClipboardViewer: React.FC<ClipboardViewerProps> = ({ handlePaste }) => {
    const [clipboardText, setClipboardText] = useState<string | undefined>();
    const { t } = useTranslation('exchange');

    const { validateAddress } = useValidateTariAddress();

    const inFlight = useRef(false);
    const mounted = useRef(false);
    const cache = useRef<{ text: string; valid: boolean; retryAt: number } | null>(null);

    useEffect(() => {
        mounted.current = true;
        const readClipboard = async () => {
            if (inFlight.current) return;
            inFlight.current = true;
            try {
                const text = await readClipboardText();
                if (!mounted.current) return;
                const cached = cache.current;
                if (cached && cached.text === text) {
                    if (cached.valid) return setClipboardText(text);
                    if (performance.now() < cached.retryAt) return;
                }
                cache.current = null;
                setClipboardText(undefined);
                if (!text) return;
                const valid = await validateAddress(text);
                if (!mounted.current) return;
                cache.current = { text, valid, retryAt: performance.now() + 10000 };
                if (valid) setClipboardText(text);
            } catch {
                if (mounted.current) setClipboardText(undefined);
            } finally {
                inFlight.current = false;
            }
        };

        void readClipboard();

        const interval = setInterval(readClipboard, 1000);

        return () => {
            mounted.current = false;
            clearInterval(interval);
        };
    }, [validateAddress]);

    return clipboardText?.length ? (
        <Container>
            <button type="button" onClick={() => handlePaste(clipboardText)} aria-label={t('paste-from-clipboard')}>
                <ClipboardIcon src="/assets/img/copy-clipboard.svg" alt="" />
            </button>
            <ContentContainer>
                <Title>{t('paste-from-clipboard')}</Title>
                <TextContainer>
                    <ClipboardText>{clipboardText}</ClipboardText>
                </TextContainer>
            </ContentContainer>
        </Container>
    ) : null;
};
