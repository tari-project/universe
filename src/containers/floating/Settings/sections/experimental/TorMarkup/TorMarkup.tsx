import { invoke } from '@tauri-apps/api/core';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { Trans, useTranslation } from 'react-i18next';

import { ToggleSwitch } from '@app/components/elements/inputs/switch/ToggleSwitch.tsx';

import { Typography } from '@app/components/elements/Typography';
import { TorBridgeType, TorConfig } from '@app/types/app-status';
import { Input } from '@app/components/elements/inputs/Input';
import { Select } from '@app/components/elements/inputs/Select.tsx';
import { TextArea } from '@app/components/elements/inputs/TextArea.tsx';

import { Stack } from '@app/components/elements/Stack.tsx';
import { Button } from '@app/components/elements/buttons/Button.tsx';

import {
    SettingsGroup,
    SettingsGroupAction,
    SettingsGroupContent,
    SettingsGroupTitle,
    SettingsGroupWrapper,
} from '../../../components/SettingsGroup.styles.ts';
import { TorDebug } from './TorDebug';
import { ErrorTypography, TorSettingsContainer } from './TorMarkup.styles';

import { type } from '@tauri-apps/plugin-os';
import { setUseTor } from '@app/store/actions/config/core.ts';
import { useConfigCoreStore } from '@app/store/stores/config/useConfigCoreStore.ts';

interface EditedTorConfig {
    // it's also string here to prevent an empty value
    control_port: string | number;
    use_bridges: boolean;
    bridge_type: TorBridgeType;
    // Raw textarea lines, trimmed and stripped of blanks by parseBridges
    bridges: string[];
}

const BRIDGE_TYPES: TorBridgeType[] = ['obfs4', 'snowflake', 'meek', 'custom'];
const BRIDGE_TRANSPORTS = ['obfs4', 'snowflake', 'webtunnel', 'meek_lite'];
const IPV4_OCTET = '(25[0-5]|2[0-4]\\d|1\\d\\d|[1-9]?\\d)';
const IPV4 = new RegExp(`^${IPV4_OCTET}(\\.${IPV4_OCTET}){3}$`);

const parseBridges = (lines: string[]) => lines.map((line) => line.trim()).filter(Boolean);

// Mirrors validate_custom_bridges in tor_adapter.rs: a known transport or a vanilla IP:PORT / [IPv6]:PORT bridge.
const isValidBridge = (line: string) => {
    const token = line.split(/\s+/)[0];
    if (BRIDGE_TRANSPORTS.includes(token)) return true;
    const address = /^(?:\[([^\]]+)\]|([^:]+)):(\d{1,5})$/.exec(token);
    if (!address || Number(address[3]) > 65535) return false;
    if (address[2] !== undefined) return IPV4.test(address[2]);
    try {
        // The URL parser rejects malformed IPv6 hosts.
        return new URL(`http://[${address[1]}]`).hostname !== '';
    } catch {
        return false;
    }
};

const hasBridgeError = (bridges: string[]) => bridges.length === 0 || !bridges.every(isValidBridge);

const hasControlPortError = (cp: number) => {
    return !cp || cp <= 0;
};

export const TorMarkup = () => {
    const { t } = useTranslation('settings', { useSuspense: false });
    const defaultUseTor = useConfigCoreStore((s) => s.use_tor);
    const [hasCheckedOs, setHasCheckedOs] = useState(false);
    const [defaultTorConfig, setDefaultTorConfig] = useState<TorConfig>();
    const [isMac, setIsMac] = useState(false);
    const [editedUseTor, setEditedUseTor] = useState(Boolean(defaultUseTor));
    const [editedConfig, setEditedConfig] = useState<EditedTorConfig>();
    const [isRandomControlPort, setIsRandomControlPort] = useState(false);

    const checkPlatform = useCallback(async () => {
        const osType = type();
        if (osType) {
            setIsMac(osType === 'macos');

            setHasCheckedOs(true);
        }
    }, []);

    useEffect(() => {
        if (hasCheckedOs) return;
        checkPlatform();
    }, [checkPlatform, hasCheckedOs]);

    useEffect(() => {
        invoke('get_tor_config')
            .then((torConfig: TorConfig) => {
                setEditedConfig(torConfig);
                setDefaultTorConfig(torConfig);
                setIsRandomControlPort(!torConfig?.control_port);
            })
            .catch((e) => {
                console.error('Get Tor config error:', e);
            });
    }, []);

    const onSave = useCallback(async () => {
        if (editedUseTor !== defaultUseTor) {
            await setUseTor(editedUseTor);
        }

        if (editedConfig && JSON.stringify(defaultTorConfig) !== JSON.stringify(editedConfig)) {
            const config = {
                ...editedConfig,
                control_port: Number(editedConfig.control_port),
                bridges: parseBridges(editedConfig.bridges),
            };
            try {
                console.info('Updating Tor Config: ', config);
                const updatedConfig = await invoke('set_tor_config', { config });
                setDefaultTorConfig(updatedConfig);
                setEditedConfig((current) => (current === editedConfig ? updatedConfig : current));
            } catch (error) {
                console.error('Update Tor config error:', error);
            }
        }
    }, [defaultTorConfig, defaultUseTor, editedConfig, editedUseTor]);

    const customBridgesError = hasBridgeError(parseBridges(editedConfig?.bridges ?? []));
    const bridgeTypeOptions = useMemo(
        () => BRIDGE_TYPES.map((value) => ({ value, label: t(`tor-bridge-types.${value}`) })),
        [t]
    );

    const isSaveButtonVisible = useMemo(() => {
        if (editedUseTor !== defaultUseTor) return true;

        if (!editedConfig || JSON.stringify(defaultTorConfig) === JSON.stringify(editedConfig)) return false;
        if (editedConfig.use_bridges && editedConfig.bridge_type === 'custom' && customBridgesError) return false;
        return isRandomControlPort || Number(editedConfig.control_port) > 0;
    }, [customBridgesError, defaultTorConfig, defaultUseTor, editedConfig, editedUseTor, isRandomControlPort]);

    const toggleUseBridges = useCallback(() => {
        setEditedConfig((prev) => ({
            ...(prev as EditedTorConfig),
            use_bridges: !prev?.use_bridges,
        }));
    }, []);

    const toggleRandomControlPort = useCallback(() => {
        setEditedConfig((prev) => ({
            ...(prev as EditedTorConfig),
            control_port: isRandomControlPort ? prev?.control_port || 9051 : 0,
        }));
        setIsRandomControlPort((prev) => !prev);
    }, [isRandomControlPort]);

    return (
        <>
            <SettingsGroupWrapper>
                <SettingsGroup>
                    <SettingsGroupContent>
                        <SettingsGroupTitle>
                            <Typography variant="h6">
                                <Trans>Tor</Trans>
                            </Typography>
                        </SettingsGroupTitle>
                        <Typography>{t('setup-tor-settings')}</Typography>
                    </SettingsGroupContent>
                    <SettingsGroupAction style={{ alignItems: 'center' }}>
                        {isSaveButtonVisible && (
                            <Button size="smaller" onClick={onSave}>
                                {t('save')}
                            </Button>
                        )}
                        <ToggleSwitch checked={editedUseTor} onChange={() => setEditedUseTor((p) => !p)} />
                    </SettingsGroupAction>
                </SettingsGroup>

                {editedUseTor && editedConfig ? (
                    <TorSettingsContainer $isMac={isMac}>
                        <Stack
                            direction="row"
                            justifyContent="space-between"
                            alignItems="center"
                            style={{ marginBottom: '16px' }}
                        >
                            <Typography variant="h6">{t('control-port')}</Typography>
                            <ToggleSwitch
                                label={t('use-random-control-port')}
                                checked={isRandomControlPort}
                                onChange={toggleRandomControlPort}
                            />
                        </Stack>

                        {!isRandomControlPort && (
                            <Stack style={{ width: '100%' }} direction="column">
                                <Input
                                    name="control-port"
                                    value={editedConfig.control_port}
                                    placeholder="9051"
                                    hasError={hasControlPortError(+editedConfig.control_port)}
                                    onChange={({ target }) => {
                                        if (target.value && isNaN(+target.value)) return;
                                        setEditedConfig((prev) => ({
                                            ...(prev as EditedTorConfig),
                                            control_port: target.value !== '' ? +target.value.trim() : '',
                                        }));
                                    }}
                                />
                                <ErrorTypography variant="p">
                                    {hasControlPortError(+editedConfig.control_port) &&
                                        t('errors.invalid-control-port')}
                                </ErrorTypography>
                            </Stack>
                        )}

                        <Stack
                            direction="row"
                            justifyContent="space-between"
                            alignItems="center"
                            style={{ marginBottom: '16px' }}
                        >
                            <Typography variant="h6">{t('tor-bridges')}</Typography>
                            <ToggleSwitch
                                label={t('use-tor-bridges')}
                                checked={editedConfig.use_bridges}
                                onChange={toggleUseBridges}
                            />
                        </Stack>

                        {editedConfig.use_bridges && (
                            <Stack gap={8}>
                                <Typography variant="p">{t('tor-bridge-type')}</Typography>
                                <Select
                                    options={bridgeTypeOptions}
                                    selectedValue={editedConfig.bridge_type}
                                    onChange={(value) =>
                                        setEditedConfig((prev) => ({
                                            ...(prev as EditedTorConfig),
                                            bridge_type: value as TorBridgeType,
                                        }))
                                    }
                                    variant="bordered"
                                />
                                {editedConfig.bridge_type === 'custom' && (
                                    <>
                                        <TextArea
                                            aria-label={t('tor-bridges')}
                                            aria-invalid={customBridgesError}
                                            aria-describedby="tor-custom-bridges-error"
                                            placeholder={t('tor-custom-bridges-placeholder')}
                                            value={editedConfig.bridges.join('\n')}
                                            rows={4}
                                            onChange={({ target }) =>
                                                setEditedConfig((prev) => ({
                                                    ...(prev as EditedTorConfig),
                                                    bridges: target.value.split('\n'),
                                                }))
                                            }
                                        />
                                        <ErrorTypography id="tor-custom-bridges-error" variant="p">
                                            {customBridgesError && t('errors.invalid-bridge')}
                                        </ErrorTypography>
                                    </>
                                )}
                            </Stack>
                        )}
                    </TorSettingsContainer>
                ) : null}
            </SettingsGroupWrapper>
            {defaultUseTor && hasCheckedOs && <TorDebug />}
        </>
    );
};
