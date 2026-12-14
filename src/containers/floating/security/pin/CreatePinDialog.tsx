import { respondToPin, useSecurityStore } from '@app/store/useSecurityStore.ts';
import { useWalletStore } from '@app/store/useWalletStore.ts';
import { Dialog, DialogContent } from '@app/components/elements/dialog/Dialog.tsx';
import { Header, Wrapper } from './styles.ts';
import { useState } from 'react';
import CreateComplete from '@app/components/security/pin/CreateComplete.tsx';
import CreatePin from '@app/components/security/pin/CreatePin.tsx';
import CloseButton from '@app/components/elements/buttons/CloseButton.tsx';

export default function CreatePinDialog() {
    const modal = useSecurityStore((s) => s.modal);
    const setModal = useSecurityStore((s) => s.setModal);

    const pinPromptId = useSecurityStore((s) => s.pinPromptId);
    const isPinLocked = useWalletStore((s) => s.is_pin_locked);

    // Answering the prompt only hands the PIN to the backend, which can still drop it or fail to
    // encipher the seeds. The PIN exists once the backend reports the wallet as PIN locked.
    const [submitted, setSubmitted] = useState<{ promptId: number | null } | null>(null);
    const isSubmitted = submitted !== null && submitted.promptId === pinPromptId;
    const showComplete = isSubmitted && isPinLocked === true;
    const isOpen = modal === 'create_pin';

    function handleClose() {
        void respondToPin();
        setSubmitted(null);
        setModal(null);
    }

    function handleSubmit(pin: string) {
        setSubmitted({ promptId: pinPromptId });
        void respondToPin(pin);
    }

    const markup = showComplete ? (
        <CreateComplete onClose={handleClose} />
    ) : (
        <CreatePin onSubmit={handleSubmit} onClose={handleClose} isSubmitting={isSubmitted} />
    );

    return (
        <Dialog open={isOpen} onOpenChange={handleClose}>
            <DialogContent variant="transparent">
                <Wrapper>
                    <Header>
                        <div /> <CloseButton onClick={handleClose} />
                    </Header>
                    {markup}
                </Wrapper>
            </DialogContent>
        </Dialog>
    );
}
