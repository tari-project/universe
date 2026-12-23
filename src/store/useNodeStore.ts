import { create } from 'zustand';
import { t } from 'i18next';
import { addToast } from '@app/components/ToastStack/useToastStore';
import { BackgroundNodeSyncUpdatePayload } from '@app/types/events-payloads';
import { deepEqual } from '@app/utils/objectDeepEqual.ts';
import { BaseNodeStatus } from '@app/types/app-status';
import { NodeIdentity, NodeType } from '@app/types/mining/node.ts';

interface NodeStoreState {
    node_type?: NodeType;
    node_identity?: NodeIdentity;
    node_connection_address?: string;
    backgroundNodeSyncLastUpdate?: BackgroundNodeSyncUpdatePayload;
    tor_entry_guards: string[];
    isNodeConnected: boolean;
    base_node_status?: BaseNodeStatus;
    moveDataConfirmed: boolean;
}

const initialState: NodeStoreState = {
    node_type: undefined,
    node_identity: {
        public_key: '',
        public_addresses: [],
    },
    node_connection_address: '',
    tor_entry_guards: [],
    isNodeConnected: false,
    moveDataConfirmed: false,
    base_node_status: undefined,
};

export const useNodeStore = create<NodeStoreState>()(() => ({
    ...initialState,
}));

export const setNodeStoreState = (newState: Partial<NodeStoreState>) => {
    useNodeStore.setState((state) => ({ ...state, ...newState }));
};

export const updateNodeType = (node_type: NodeType) => {
    setNodeStoreState({ ...initialState, node_type });
};

// The node fell back to TCP because Tor failed; keep the warning up until the user dismisses it.
export const showTorFallbackToast = (reason: string) => {
    addToast({
        id: 'tor-fallback',
        title: t('tor-unavailable-fallback', { ns: 'settings' }),
        text: reason,
        type: 'warning',
        timeout: 24 * 60 * 60 * 1000, // ponytail: no sticky toast type; a day reads as sticky, stays under setTimeout's 2^31 ms cap
    });
};

export const setTorEntryGuards = (tor_entry_guards: string[]) => {
    setNodeStoreState({
        tor_entry_guards: tor_entry_guards.filter((e) => e.split(' ')[1] === 'up').map((e) => e.split(' ')[0]),
    });
};

export const setBackgroundNodeState = (backgroundNodeSyncLastUpdate: BackgroundNodeSyncUpdatePayload) => {
    useNodeStore.setState((currentState) => {
        const current = currentState.backgroundNodeSyncLastUpdate;
        const isEqual = deepEqual(current, backgroundNodeSyncLastUpdate);

        if (isEqual) return currentState;

        return { backgroundNodeSyncLastUpdate };
    });
};

export const setMoveDataConfirmed = (moveDataConfirmed: boolean) => useNodeStore.setState({ moveDataConfirmed });
