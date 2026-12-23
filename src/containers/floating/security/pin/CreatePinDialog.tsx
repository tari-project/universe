import { respondToPin, useIsWalletSecurityMandatory, useSecurityStore } from '@app/store/useSecurityStore.ts';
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
    const pinCreatedPromptId = useSecurityStore((s) => s.pinCreatedPromptId);
    const isMandatory = useIsWalletSecurityMandatory();

    // The prompt this dialog answered. Sending the answer is only an emit; the PIN is set
    // once the backend reports PinCreated for this prompt (or closes the dialog on failure).
    const [submittedPromptId, setSubmittedPromptId] = useState<number | null>(null);
    const isOpen = modal === 'create_pin';
    const isSubmitting = submittedPromptId != null && submittedPromptId === pinPromptId;
    const showComplete = submittedPromptId != null && submittedPromptId === pinCreatedPromptId;
    const isBlocking = isMandatory && !showComplete;

    function handleClose() {
        if (isBlocking) {
            return;
        }
        void respondToPin();
        setSubmittedPromptId(null);
        setModal(null);
    }

    function handleSubmit(pin: string) {
        setSubmittedPromptId(pinPromptId);
        void respondToPin(pin);
    }

    const markup = showComplete ? (
        <CreateComplete onClose={handleClose} />
    ) : (
        <CreatePin onSubmit={handleSubmit} onClose={handleClose} isSubmitting={isSubmitting} />
    );

    return (
        <Dialog open={isOpen} onOpenChange={handleClose} disableClose={isBlocking}>
            <DialogContent variant="transparent">
                <Wrapper>
                    <Header>
                        <div /> {!isBlocking && <CloseButton onClick={handleClose} />}
                    </Header>
                    {markup}
                </Wrapper>
            </DialogContent>
        </Dialog>
    );
}
