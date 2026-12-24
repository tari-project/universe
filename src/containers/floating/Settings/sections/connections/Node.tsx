import { useTranslation } from 'react-i18next';
import { useShallow } from 'zustand/react/shallow';

import { Typography } from '@app/components/elements/Typography.tsx';
import { Stack } from '@app/components/elements/Stack.tsx';

import {
    SettingsGroup,
    SettingsGroupContent,
    SettingsGroupTitle,
    SettingsGroupWrapper,
} from '../../components/SettingsGroup.styles.ts';
import { useNodeStore } from '@app/store/useNodeStore.ts';
import { NodeType } from '@app/types/mining/node.ts';

const getNodeType = (nodeType?: NodeType) => {
    if (!nodeType) return 'N/A';
    if (nodeType == 'LocalAfterRemote') return 'Local';
    if (nodeType == 'RemoteUntilLocal') return 'Remote';
    return nodeType;
};

export default function Node() {
    const { t } = useTranslation('settings', { useSuspense: false });
    const node_type = useNodeStore((state) => state.node_type);
    const publicKey = useNodeStore((state) => state.node_identity?.public_key);
    const publicAddresses = useNodeStore(useShallow((state) => state.node_identity?.public_addresses));
    const node_connection_address = useNodeStore((state) => state.node_connection_address);

    return (
        <SettingsGroupWrapper>
            <SettingsGroup>
                <SettingsGroupContent>
                    <SettingsGroupTitle>
                        <Typography variant="h6">{t('minotari-node')}</Typography>
                    </SettingsGroupTitle>
                    <SettingsGroupContent>
                        <Stack direction="column" gap={20}>
                            <Stack alignItems="flex-start">
                                <Stack direction="row">
                                    <Typography>{t('node-type')}</Typography>
                                    <Typography>
                                        <b>{getNodeType(node_type)}</b>
                                    </Typography>
                                </Stack>
                                <Stack direction="row">
                                    <Typography>{t('node-public-key')}</Typography>
                                    <Typography>
                                        <b>{publicKey || 'N/A'}</b>
                                    </Typography>
                                </Stack>
                                <Stack direction="row">
                                    <Typography>{t('node-public-address')}</Typography>
                                    <Typography>
                                        <b>{publicAddresses?.join(', ') || 'N/A'}</b>
                                    </Typography>
                                </Stack>
                                <Stack direction="row">
                                    <Typography>{t('node-connection-address')}</Typography>
                                    <Typography>
                                        <b>{node_connection_address || 'N/A'}</b>
                                    </Typography>
                                </Stack>
                            </Stack>
                        </Stack>
                    </SettingsGroupContent>
                </SettingsGroupContent>
            </SettingsGroup>
        </SettingsGroupWrapper>
    );
}
