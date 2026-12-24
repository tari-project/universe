/**
 * @vitest-environment jsdom
 */
import { afterEach, beforeEach, describe, expect, it, vi, type Mock } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { act, fireEvent, render, screen, waitFor } from '@app/test/test-utils';
import { useConfigCoreStore } from '@app/store/stores/config/useConfigCoreStore';
import { TorMarkup } from './TorMarkup';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/plugin-os', () => ({ type: () => 'linux' }));
vi.mock('@app/store/actions', () => ({ setError: vi.fn() }));
vi.mock('@app/store/actions/config/core.ts', () => ({ setUseTor: vi.fn() }));
vi.mock('react-i18next', () => ({
    Trans: ({ children }: { children: string }) => children,
    useTranslation: () => ({ t: (key: string) => key }),
    initReactI18next: { type: '3rdParty', init: vi.fn() },
}));

const invokeMock = invoke as unknown as Mock<(cmd: string, payload?: unknown) => Promise<unknown>>;
const originalBridge = 'obfs4 192.0.2.1:443 FINGERPRINT cert=original iat-mode=0';
const escapedBridge = 'obfs4 192.0.2.1:443 FINGERPRINT cert=ab&#43;cd iat-mode=0';
const decodedBridge = 'obfs4 192.0.2.1:443 FINGERPRINT cert=ab+cd iat-mode=0';
const webtunnelBridge = 'webtunnel [2001:db8::1]:443 FINGERPRINT url=https://example.com/path ver=0.0.1';
const config = { control_port: 9051, use_bridges: true, bridge_type: 'custom', bridges: [originalBridge] };
const placeholder = 'tor-custom-bridges-placeholder';

describe('TorMarkup', () => {
    beforeEach(() => {
        useConfigCoreStore.setState({ use_tor: true });
        invokeMock.mockReset();
        invokeMock.mockResolvedValue(config);
    });

    afterEach(() => useConfigCoreStore.setState({ use_tor: false }));

    it('shows the normalized bridge and clears Save after saving', async () => {
        invokeMock.mockImplementation((cmd) =>
            Promise.resolve(cmd === 'set_tor_config' ? { ...config, bridges: [decodedBridge] } : config)
        );
        render(<TorMarkup />);

        const bridgeInput = await screen.findByPlaceholderText(placeholder);
        fireEvent.change(bridgeInput, { target: { value: escapedBridge } });
        fireEvent.click(screen.getByRole('button', { name: 'save' }));

        await waitFor(() => expect(bridgeInput).toHaveValue(decodedBridge));
        expect(screen.queryByRole('button', { name: 'save' })).not.toBeInTheDocument();
    });

    it('keeps edits made while a save is pending', async () => {
        let finishSave!: (saved: unknown) => void;
        invokeMock.mockImplementation((cmd) =>
            cmd === 'set_tor_config'
                ? new Promise((resolve) => {
                      finishSave = resolve;
                  })
                : Promise.resolve(config)
        );
        render(<TorMarkup />);

        const bridgeInput = await screen.findByPlaceholderText(placeholder);
        fireEvent.change(bridgeInput, { target: { value: escapedBridge } });
        fireEvent.click(screen.getByRole('button', { name: 'save' }));
        await waitFor(() => expect(invokeMock).toHaveBeenCalledWith('set_tor_config', expect.anything()));

        const newerBridge = 'obfs4 192.0.2.2:443 FINGERPRINT cert=newer iat-mode=0';
        fireEvent.change(bridgeInput, { target: { value: newerBridge } });
        await act(async () => finishSave({ ...config, bridges: [decodedBridge] }));

        expect(bridgeInput).toHaveValue(newerBridge);
        expect(screen.getByRole('button', { name: 'save' })).toBeInTheDocument();
    });

    it('turning bridges on selects built-in obfs4 without any network request', async () => {
        invokeMock.mockResolvedValue({ control_port: 0, use_bridges: false, bridge_type: 'obfs4', bridges: [] });
        render(<TorMarkup />);

        fireEvent.click(await screen.findByLabelText('use-tor-bridges'));

        expect(screen.getByRole('combobox')).toHaveTextContent('tor-bridge-types.obfs4');
        expect(screen.queryByPlaceholderText(placeholder)).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole('button', { name: 'save' }));
        await waitFor(() =>
            expect(invokeMock).toHaveBeenCalledWith('set_tor_config', {
                config: { control_port: 0, use_bridges: true, bridge_type: 'obfs4', bridges: [] },
            })
        );
        // TorDebug polls entry guards on its own; nothing else may be invoked.
        const commands = invokeMock.mock.calls.map(([cmd]) => cmd).filter((cmd) => cmd !== 'get_tor_entry_guards');
        expect(commands).toEqual(['get_tor_config', 'set_tor_config']);
    });

    it('offers every bridge type and keeps Save for a built-in type with a random control port', async () => {
        invokeMock.mockResolvedValue({ ...config, control_port: 0, bridges: [] });
        render(<TorMarkup />);

        await screen.findByPlaceholderText(placeholder);
        expect(screen.queryByRole('button', { name: 'save' })).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole('combobox'));
        expect(screen.getAllByRole('option').map((option) => option.textContent)).toEqual([
            'tor-bridge-types.obfs4',
            'tor-bridge-types.snowflake',
            'tor-bridge-types.meek',
            'tor-bridge-types.custom',
        ]);
        fireEvent.click(screen.getByRole('option', { name: 'tor-bridge-types.snowflake' }));

        expect(screen.queryByPlaceholderText(placeholder)).not.toBeInTheDocument();
        expect(screen.getByRole('button', { name: 'save' })).toBeInTheDocument();
    });

    it('flags invalid custom lines and hides Save until every line is valid', async () => {
        render(<TorMarkup />);

        const bridgeInput = await screen.findByPlaceholderText(placeholder);
        fireEvent.change(bridgeInput, { target: { value: `${decodedBridge}\n\n  \nbogus 192.0.2.9:443` } });
        expect(screen.getByText('errors.invalid-bridge')).toBeInTheDocument();
        expect(screen.queryByRole('button', { name: 'save' })).not.toBeInTheDocument();

        fireEvent.change(bridgeInput, { target: { value: '[2001:db8::zz]:9001 FINGERPRINT' } });
        expect(screen.getByText('errors.invalid-bridge')).toBeInTheDocument();

        fireEvent.change(bridgeInput, { target: { value: '\n  \n' } });
        expect(screen.getByText('errors.invalid-bridge')).toBeInTheDocument();
        expect(screen.queryByRole('button', { name: 'save' })).not.toBeInTheDocument();

        fireEvent.change(bridgeInput, {
            target: { value: `${decodedBridge}\n\n ${webtunnelBridge} \n192.0.2.5:9001 FP\n[2001:db8::5]:9001\n` },
        });
        expect(screen.queryByText('errors.invalid-bridge')).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole('button', { name: 'save' }));
        await waitFor(() =>
            expect(invokeMock).toHaveBeenCalledWith('set_tor_config', {
                config: {
                    ...config,
                    bridges: [decodedBridge, webtunnelBridge, '192.0.2.5:9001 FP', '[2001:db8::5]:9001'],
                },
            })
        );
    });
});
