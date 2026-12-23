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

const invokeMock = invoke as unknown as Mock<(cmd: string) => Promise<unknown>>;
const originalBridge = 'obfs4 192.0.2.1:443 FINGERPRINT cert=original iat-mode=0';
const escapedBridge = 'obfs4 192.0.2.1:443 FINGERPRINT cert=ab&#43;cd iat-mode=0';
const decodedBridge = 'obfs4 192.0.2.1:443 FINGERPRINT cert=ab+cd iat-mode=0';
const config = { control_port: 9051, use_bridges: true, bridges: [originalBridge, originalBridge] };

describe('TorMarkup', () => {
    beforeEach(() => {
        useConfigCoreStore.setState({ use_tor: true });
        invokeMock.mockReset();
        invokeMock.mockResolvedValue(config);
    });

    afterEach(() => useConfigCoreStore.setState({ use_tor: false }));

    it('shows the normalized bridge and clears Save after saving', async () => {
        invokeMock.mockImplementation((cmd) =>
            Promise.resolve(cmd === 'set_tor_config' ? { ...config, bridges: [decodedBridge, originalBridge] } : config)
        );
        render(<TorMarkup />);

        const [bridgeInput] = await screen.findAllByPlaceholderText('obfs4 IP:PORT FINGERPRINT cert=CERT iat-mode=0');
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

        const [bridgeInput] = await screen.findAllByPlaceholderText('obfs4 IP:PORT FINGERPRINT cert=CERT iat-mode=0');
        fireEvent.change(bridgeInput, { target: { value: escapedBridge } });
        fireEvent.click(screen.getByRole('button', { name: 'save' }));
        await waitFor(() => expect(invokeMock).toHaveBeenCalledWith('set_tor_config', expect.anything()));

        const newerBridge = 'obfs4 192.0.2.2:443 FINGERPRINT cert=newer iat-mode=0';
        fireEvent.change(bridgeInput, { target: { value: newerBridge } });
        await act(async () => finishSave({ ...config, bridges: [decodedBridge, originalBridge] }));

        expect(bridgeInput).toHaveValue(newerBridge);
        expect(screen.getByRole('button', { name: 'save' })).toBeInTheDocument();
    });
});
