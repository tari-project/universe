import { describe, it, expect, vi } from 'vitest';
import { Profiler } from 'react';
import { act, render, screen } from '@app/test/test-utils';
import { useNodeStore } from '@app/store/useNodeStore';
import Node from './Node';

vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () => ({ isMinimized: vi.fn().mockResolvedValue(false) }),
}));

describe('node identity display', () => {
    it('test_equal_identity_display_does_not_render_and_changed_fields_do', () => {
        const addresses = ['one', 'two'];
        const join = vi.spyOn(addresses, 'join');
        useNodeStore.setState({ node_identity: { public_key: 'key', public_addresses: addresses } });
        const commit = vi.fn();
        render(
            <Profiler id="node" onRender={commit}>
                <Node />
            </Profiler>
        );
        expect(screen.getByText('one, two')).toBeInTheDocument();
        commit.mockClear();
        join.mockClear();
        act(() => useNodeStore.setState({ isNodeConnected: true }));
        expect(join).not.toHaveBeenCalled();
        join.mockRestore();
        act(() => useNodeStore.setState({ node_identity: { public_key: 'key', public_addresses: ['one', 'two'] } }));
        expect(commit).not.toHaveBeenCalled();
        act(() => useNodeStore.setState({ node_identity: { public_key: 'key', public_addresses: ['three'] } }));
        expect(screen.getByText('three')).toBeInTheDocument();
        act(() => useNodeStore.setState({ node_identity: { public_key: 'new-key', public_addresses: ['three'] } }));
        expect(screen.getByText('new-key')).toBeInTheDocument();
    });
});
