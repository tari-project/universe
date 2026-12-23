import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { act, fireEvent, render, screen, waitFor } from '@app/test/test-utils';
import { useWalletStore } from '@app/store/useWalletStore.ts';
import { useMiningStore } from '@app/store';
import { initialState, useL2WalletStore } from '@app/store/useL2WalletStore.ts';
import { useConfigCoreStore } from '@app/store/stores/config/useConfigCoreStore.ts';
import { useConfigUIStore } from '@app/store/useAppConfigStore.ts';
import { useUIStore } from '@app/store/useUIStore.ts';
import { useAirdropStore } from '@app/store/useAirdropStore.ts';
import { FEATURE_FLAGS } from '@app/store/consts.ts';
import type { L2WalletState } from '@app/types/events-payloads.ts';
import { Network, networkSupportsL2 } from '@app/utils/network';
import SettingsNavigation from '../../components/Navigation.tsx';
import { L2Settings } from './L2Settings';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
// Like the setup stub, but shows the interpolated reason so error text can be asserted.
vi.mock('react-i18next', () => ({
    useTranslation: () => ({
        t: (key: string, options?: { reason?: string }) => (options?.reason ? `${key}: ${options.reason}` : key),
        i18n: { language: 'en', changeLanguage: vi.fn() },
    }),
    initReactI18next: { type: '3rdParty', init: vi.fn() },
}));
vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: vi.fn(() => ({ onCloseRequested: vi.fn(), listen: vi.fn() })),
}));

const ESME_A = 'https://esme-indexer-a.ootle.tari.com/';
const ESME_B = 'https://esme-indexer-b.ootle.tari.com/';

const enabledState: L2WalletState = {
    enabled: true,
    locked: false,
    seed_source: 'l1',
    accounts: [
        {
            name: 'recovered-account-0',
            address: 'otl_esm_test',
            component_address: 'component_test',
            public_key: 'ab'.repeat(32),
            is_default: true,
            balance: { revealed: 0, confidential: 0, total: '0' },
            history: [],
            transactions: [],
        },
    ],
};

const serve = (state: L2WalletState) =>
    vi
        .mocked(invoke)
        .mockImplementation((async (cmd: string) => (cmd === 'l2_get_state' ? state : undefined)) as typeof invoke);

describe('Layer 2 settings tab', () => {
    beforeEach(() => useAirdropStore.setState({ features: undefined }));

    it.each([
        ['esmeralda without flags', Network.Esmeralda, undefined, false],
        [
            'esmeralda with the wallet-available flag',
            Network.Esmeralda,
            [FEATURE_FLAGS.FF_OOTLE_WALLET_AVAILABLE],
            true,
        ],
        ['mainnet before flags load', Network.MainNet, undefined, false],
        ['mainnet without the wallet-available flag', Network.MainNet, ['polling'], false],
        ['mainnet with the wallet-available flag', Network.MainNet, [FEATURE_FLAGS.FF_OOTLE_WALLET_AVAILABLE], true],
        ['mainnet with only the live flag', Network.MainNet, [FEATURE_FLAGS.FF_OOTLE_MAINNET_LIVE], true],
        ['localnet without flags', Network.LocalNet, undefined, true],
    ])('L2 tab visibility on %s', (_, network, features, shown) => {
        useMiningStore.setState({ network });
        useAirdropStore.setState({ features: features as string[] | undefined });
        render(<SettingsNavigation activeSection="general" onChangeActiveSection={vi.fn()} />);
        expect(!!screen.queryByTestId('settings-tab-l2')).toBe(shown);
    });

    it('drops the L2 tab when the wallet-available flag is pulled', () => {
        useMiningStore.setState({ network: Network.MainNet });
        useAirdropStore.setState({ features: [FEATURE_FLAGS.FF_OOTLE_WALLET_AVAILABLE] });
        render(<SettingsNavigation activeSection="general" onChangeActiveSection={vi.fn()} />);
        expect(screen.getByTestId('settings-tab-l2')).toBeInTheDocument();

        act(() => useAirdropStore.setState({ features: [] }));
        expect(screen.queryByTestId('settings-tab-l2')).not.toBeInTheDocument();
    });

    it.each([Network.StageNet, Network.NextNet, Network.Igor])('hides the L2 tab on %s', (network) => {
        useMiningStore.setState({ network });
        render(<SettingsNavigation activeSection="general" onChangeActiveSection={vi.fn()} />);
        expect(screen.queryByTestId('settings-tab-l2')).not.toBeInTheDocument();
    });

    it('supports only mainnet, esmeralda and localnet', () => {
        for (const network of [...Object.values(Network), undefined, 'unknown', '']) {
            expect(networkSupportsL2(network)).toBe(
                network === Network.MainNet || network === Network.Esmeralda || network === Network.LocalNet
            );
        }
    });
});

describe('L2Settings', () => {
    beforeEach(() => {
        vi.mocked(invoke).mockReset();
        useL2WalletStore.setState({ ...initialState }, true);
        useConfigCoreStore.setState({ ootle_indexer_urls: undefined });
    });

    it('asks for a PIN and does not touch L2 when none is set', () => {
        useWalletStore.setState({ is_pin_locked: false });
        serve(enabledState);
        render(<L2Settings />);

        expect(screen.getByTestId('l2-settings-pin-required')).toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-account')).not.toBeInTheDocument();
        expect(invoke).not.toHaveBeenCalled();
    });

    it('shows no PIN panel and does not touch L2 while the PIN state is unknown', () => {
        useWalletStore.setState({ is_pin_locked: undefined });
        serve(enabledState);
        render(<L2Settings />);

        expect(screen.queryByTestId('l2-settings-pin-required')).not.toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-not-enabled')).not.toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-locked')).not.toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-account')).not.toBeInTheDocument();
        expect(invoke).not.toHaveBeenCalled();
    });

    it('shows a loading line and no PIN actions while the PIN state is unknown', () => {
        useWalletStore.setState({ is_pin_locked: undefined });
        serve(enabledState);
        render(<L2Settings />);

        expect(screen.getByTestId('l2-settings-pin-loading')).toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-pin-required')).not.toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-enable')).not.toBeInTheDocument();
        expect(invoke).not.toHaveBeenCalled();
    });

    it('offers Enable Layer 2 when a PIN is set but L2 is off', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        serve(initialState);
        render(<L2Settings />);

        expect(await screen.findByTestId('l2-settings-enable')).toBeInTheDocument();
        expect(invoke).toHaveBeenCalledWith('l2_get_state');
        expect(screen.queryByTestId('l2-settings-account')).not.toBeInTheDocument();
    });

    it('shows the default account address, public key and the indexers once enabled', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigCoreStore.setState({ ootle_indexer_urls: [ESME_A, ESME_B] });
        serve(enabledState);
        render(<L2Settings />);

        expect(await screen.findByTestId('l2-settings-address')).toHaveValue('otl_esm_test');
        expect(screen.getByTestId('l2-settings-public-key')).toHaveValue('ab'.repeat(32));
        expect(screen.getByTestId('l2-settings-indexer-0')).toHaveValue(ESME_A);
        expect(screen.getByTestId('l2-settings-indexer-1')).toHaveValue(ESME_B);
        expect(screen.getByTestId('l2-settings-indexer-new')).toHaveValue('');
        expect(screen.queryByTestId('l2-settings-enable')).not.toBeInTheDocument();
    });

    it('shows only the add field when the config has no indexers', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigCoreStore.setState({ ootle_indexer_urls: undefined });
        serve(enabledState);
        render(<L2Settings />);

        await screen.findByTestId('l2-settings-address');
        expect(screen.queryByTestId('l2-settings-indexer-0')).not.toBeInTheDocument();
        expect(screen.getByTestId('l2-settings-indexer-new')).toHaveValue('');
    });

    it('saves an added indexer URL with the others and shows what the backend resolved', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigCoreStore.setState({ ootle_indexer_urls: [ESME_A] });
        vi.mocked(invoke).mockImplementation((async (cmd: string) => {
            if (cmd === 'l2_get_state') return enabledState;
            if (cmd === 'set_ootle_indexer_urls') return [ESME_A, 'http://localhost:18300/'];
        }) as typeof invoke);
        render(<L2Settings />);

        const field = await screen.findByTestId('l2-settings-indexer-new');
        fireEvent.change(field, { target: { value: 'http://localhost:18300' } });
        fireEvent.keyDown(field, { key: 'Enter' });

        await waitFor(() => expect(screen.getByTestId('l2-settings-indexer-1')).toHaveValue('http://localhost:18300/'));
        expect(screen.getByTestId('l2-settings-indexer-new')).toHaveValue('');
        expect(invoke).toHaveBeenCalledWith('set_ootle_indexer_urls', { urls: [ESME_A, 'http://localhost:18300'] });
        expect(useConfigCoreStore.getState().ootle_indexer_urls).toEqual([ESME_A, 'http://localhost:18300/']);
    });

    it('saves the list without a removed indexer', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigCoreStore.setState({ ootle_indexer_urls: [ESME_A, ESME_B] });
        vi.mocked(invoke).mockImplementation((async (cmd: string) => {
            if (cmd === 'l2_get_state') return enabledState;
            if (cmd === 'set_ootle_indexer_urls') return [ESME_B];
        }) as typeof invoke);
        render(<L2Settings />);

        fireEvent.click(await screen.findByTestId('l2-settings-indexer-remove-0'));

        await waitFor(() => expect(screen.getByTestId('l2-settings-indexer-0')).toHaveValue(ESME_B));
        expect(invoke).toHaveBeenCalledWith('set_ootle_indexer_urls', { urls: [ESME_B] });
        expect(screen.queryByTestId('l2-settings-indexer-1')).not.toBeInTheDocument();
    });

    it('shows why an indexer URL was refused and keeps the old ones', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigCoreStore.setState({ ootle_indexer_urls: [ESME_A] });
        vi.mocked(invoke).mockImplementation((async (cmd: string) => {
            if (cmd === 'l2_get_state') return enabledState;
            if (cmd === 'set_ootle_indexer_urls') throw 'missing host';
        }) as typeof invoke);
        render(<L2Settings />);

        const field = await screen.findByTestId('l2-settings-indexer-0');
        fireEvent.change(field, { target: { value: 'http://' } });
        fireEvent.blur(field);

        expect(await screen.findByTestId('l2-settings-indexer-error')).toBeInTheDocument();
        expect(useConfigCoreStore.getState().ootle_indexer_urls).toEqual([ESME_A]);
    });

    it('shows a duplicate indexer error and keeps the typed URL in the add row', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigCoreStore.setState({ ootle_indexer_urls: [ESME_A] });
        vi.mocked(invoke).mockImplementation((async (cmd: string) => {
            if (cmd === 'l2_get_state') return enabledState;
            if (cmd === 'set_ootle_indexer_urls') throw `${ESME_A} is already in the list`;
        }) as typeof invoke);
        render(<L2Settings />);

        const field = await screen.findByTestId('l2-settings-indexer-new');
        const typed = ESME_A.slice(0, -1);
        fireEvent.change(field, { target: { value: typed } });
        fireEvent.blur(field);

        expect(await screen.findByTestId('l2-settings-indexer-error')).toHaveTextContent('already in the list');
        expect(screen.getByTestId('l2-settings-indexer-new')).toHaveValue(typed);
        expect(invoke).toHaveBeenCalledWith('set_ootle_indexer_urls', { urls: [ESME_A, typed] });
        expect(useConfigCoreStore.getState().ootle_indexer_urls).toEqual([ESME_A]);
    });

    it('picks the seed words note from seed_source and offers the L1 seed back only after an import', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        serve(enabledState);
        const { unmount } = render(<L2Settings />);

        expect(await screen.findByTestId('l2-settings-seed-note')).toHaveTextContent('l2.seed-note-l1');
        expect(screen.queryByTestId('l2-settings-use-l1-seed')).not.toBeInTheDocument();
        unmount();

        serve({ ...enabledState, seed_source: 'imported' });
        render(<L2Settings />);
        await waitFor(() =>
            expect(screen.getByTestId('l2-settings-seed-note')).toHaveTextContent('l2.seed-note-imported')
        );
        fireEvent.click(screen.getByTestId('l2-settings-use-l1-seed'));
        fireEvent.click(await screen.findByTestId('l2-settings-use-l1-seed-confirm'));
        await waitFor(() => expect(invoke).toHaveBeenCalledWith('l2_use_l1_seed', undefined));
    });

    it('saves the side by side choice', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigUIStore.setState({ l2_side_by_side: false });
        serve(enabledState);
        render(<L2Settings />);

        fireEvent.click(await screen.findByTestId('l2-settings-side-by-side'));
        expect(useConfigUIStore.getState().l2_side_by_side).toBe(true);
        expect(invoke).toHaveBeenCalledWith('set_l2_side_by_side', { enabled: true });
    });

    it('keeps the L2 card open when turning side by side off fails to save', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        useConfigUIStore.setState({ l2_side_by_side: true });
        useUIStore.setState({ l2Open: true });
        vi.mocked(invoke).mockImplementation((async (cmd: string) => {
            if (cmd === 'l2_get_state') return enabledState;
            if (cmd === 'set_l2_side_by_side') throw 'disk full';
        }) as typeof invoke);
        render(<L2Settings />);

        fireEvent.click(await screen.findByTestId('l2-settings-side-by-side'));
        await waitFor(() => expect(invoke).toHaveBeenCalledWith('set_l2_side_by_side', { enabled: false }));
        await waitFor(() => expect(useConfigUIStore.getState().l2_side_by_side).toBe(true));
        expect(useUIStore.getState().l2Open).toBe(true);
    });

    it('hides the seed words section when L2 is off', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        serve(initialState);
        render(<L2Settings />);

        await screen.findByTestId('l2-settings-enable');
        expect(screen.queryByTestId('l2-settings-seed-words')).not.toBeInTheDocument();
    });

    it('offers Unlock Layer 2 and hides the account and seed words while locked', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        serve({ enabled: true, locked: true, seed_source: 'l1', accounts: [] });
        render(<L2Settings />);

        fireEvent.click(await screen.findByTestId('l2-settings-unlock'));
        await waitFor(() => expect(invoke).toHaveBeenCalledWith('unlock_l2_wallet'));
        expect(screen.queryByTestId('l2-settings-enable')).not.toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-account')).not.toBeInTheDocument();
        expect(screen.queryByTestId('l2-settings-seed-words')).not.toBeInTheDocument();
    });

    it('imports L2 seed words only after the confirm dialog', async () => {
        useWalletStore.setState({ is_pin_locked: true });
        serve(enabledState);
        render(<L2Settings />);
        const words = Array.from({ length: 24 }, (_, i) => `word${i}`);

        fireEvent.click(await screen.findByTestId('wallet-seed-edit'));
        fireEvent.change(screen.getByTestId('wallet-seed-input'), { target: { value: words.join(' ') } });
        await waitFor(() => expect(screen.getByTestId('wallet-seed-submit')).toBeEnabled());
        fireEvent.click(screen.getByTestId('wallet-seed-submit'));

        const confirm = await screen.findByTestId('wallet-import-confirm');
        expect(screen.getByText('l2.confirm-import')).toBeInTheDocument();
        expect(invoke).not.toHaveBeenCalledWith('l2_import_seed_words', expect.anything());
        fireEvent.click(confirm);
        await waitFor(() => expect(invoke).toHaveBeenCalledWith('l2_import_seed_words', { seedWords: words }));
    });
});
