import { beforeAll, describe, expect, it, vi } from 'vitest';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { fireEvent, render, screen } from '@app/test/test-utils';
import { useAirdropStore, type UserDetails } from '@app/store/useAirdropStore.ts';
import User from './sidebar/User';
import AirdropLogout from './Settings/Logout';

// The setup file stubs i18next; these tests need the real Trans markup parsing.
vi.unmock('i18next');
vi.unmock('react-i18next');
vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));

const showName = (name: string) => useAirdropStore.setState({ userDetails: { user: { name } } as UserDetails });

const renderSites = {
    'sidebar tooltip': () => {
        const { container } = render(<User />);
        fireEvent.focus(container.querySelector('[tabindex="0"]') as HTMLElement);
        return screen.getByText((_, el) => el?.tagName === 'P' && !!el.querySelector('strong'));
    },
    'settings logout': () => {
        render(<AirdropLogout />);
        return screen.getByText((_, el) => el?.tagName === 'P' && !!el.querySelector('strong'));
    },
};

beforeAll(async () => {
    await i18n.use(initReactI18next).init({
        lng: 'en',
        interpolation: { escapeValue: false },
        resources: {
            en: {
                airdrop: { 'logged-in-as': 'Logged in as <strong>@{{twitter}}</strong>', disconnect: 'Disconnect' },
            },
        },
    });
});

describe.each(Object.entries(renderSites))('logged-in-as on the %s', (_, renderSite) => {
    it('keeps markup in a display name as text inside the one <strong>', () => {
        showName('a</strong><strong>b & "c"');

        const line = renderSite();

        expect(line.querySelectorAll('strong')).toHaveLength(1);
        expect(line.querySelector('strong')?.textContent).toBe('@a</strong><strong>b & "c"');
    });

    it('shows an ampersand in a plain name as is', () => {
        showName('Tom & Jerry');

        const line = renderSite();

        expect(line.querySelector('strong')?.textContent).toBe('@Tom & Jerry');
    });
});
