import { fireEvent, render } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn().mockResolvedValue(undefined) }));

import { open } from '@tauri-apps/plugin-shell';
import { ReleaseNotesMarkdown } from './ReleaseNotesMarkdown';

describe('ReleaseNotesMarkdown', () => {
    beforeEach(() => {
        vi.mocked(open).mockClear();
    });

    it('opens changelog links in the system browser instead of navigating the webview', () => {
        const { container } = render(
            <ReleaseNotesMarkdown content={'Fixed the thing in [this release](https://tari.com/blog/1.6.24).'} />
        );

        const link = container.querySelector('a');
        expect(link?.getAttribute('href')).toBe('https://tari.com/blog/1.6.24');

        const event = new MouseEvent('click', { bubbles: true, cancelable: true });
        link!.dispatchEvent(event);

        expect(event.defaultPrevented).toBe(true);
        expect(open).toHaveBeenCalledWith('https://tari.com/blog/1.6.24');
    });

    it('does not hand non-web links to the shell', () => {
        const { container } = render(<ReleaseNotesMarkdown content={'[Send](tari://send)'} />);

        const link = container.querySelector('a');
        if (link) fireEvent.click(link);

        expect(open).not.toHaveBeenCalled();
    });

    it('keeps relative links inside the app instead of navigating away', () => {
        const { container } = render(<ReleaseNotesMarkdown content={'[More](./release-notes)'} />);

        const link = container.querySelector('a');
        expect(link).not.toBeNull();

        const event = new MouseEvent('click', { bubbles: true, cancelable: true });
        link!.dispatchEvent(event);

        expect(event.defaultPrevented).toBe(true);
        expect(open).not.toHaveBeenCalled();
    });

    it('renders the rest of the markdown unchanged', () => {
        const { container } = render(<ReleaseNotesMarkdown content={'## Fixes\n\n- one\n- two'} />);

        expect(container.querySelector('h2')?.textContent).toBe('Fixes');
        expect(container.querySelectorAll('li')).toHaveLength(2);
    });
});
