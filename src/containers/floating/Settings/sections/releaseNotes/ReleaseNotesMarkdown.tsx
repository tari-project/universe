import type { MouseEvent, ReactNode } from 'react';
import ReactMarkdown from 'react-markdown';
import { open } from '@tauri-apps/plugin-shell';
import { isAllowedExternalUrl } from '@app/utils/externalUrl';

// Changelog links have to leave the webview. A plain anchor replaces the app with the
// target page, and there is no URL bar or back button to come back from it.
function ReleaseNoteLink({ href, children }: { href?: string; children?: ReactNode }) {
    const handleClick = (event: MouseEvent<HTMLAnchorElement>) => {
        event.preventDefault();
        if (!isAllowedExternalUrl(href)) return;
        open(href).catch((e) => console.error('Could not open release notes link', e));
    };

    return (
        <a href={href} onClick={handleClick}>
            {children}
        </a>
    );
}

export const ReleaseNotesMarkdown = ({ content }: { content: string }) => (
    <ReactMarkdown components={{ a: ReleaseNoteLink }}>{content}</ReactMarkdown>
);
