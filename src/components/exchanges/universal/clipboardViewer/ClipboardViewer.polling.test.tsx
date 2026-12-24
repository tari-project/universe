import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { StrictMode } from 'react';
import { act, fireEvent, render, screen } from '@testing-library/react';
vi.mock('./styles', () => ({
    Container: 'div',
    ClipboardIcon: 'img',
    ContentContainer: 'div',
    Title: 'div',
    TextContainer: 'div',
    ClipboardText: 'span',
}));
vi.mock('@app/utils/clipboard', () => ({ readClipboardText: vi.fn() }));
import { readClipboardText } from '@app/utils/clipboard';
import { invoke } from '@tauri-apps/api/core';
import { ClipboardViewer } from './ClipboardViewer';
beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(readClipboardText).mockReset().mockResolvedValue('address');
    vi.mocked(invoke).mockReset().mockResolvedValue(undefined);
});
afterEach(() => {
    vi.useRealTimers();
});
it('test_clipboard_valid_cached_and_empty_clears', async () => {
    const handlePaste = vi.fn();
    render(<ClipboardViewer handlePaste={handlePaste} />);
    await act(async () => vi.advanceTimersByTimeAsync(4000));
    expect(invoke).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole('button', { name: /paste-from-clipboard/ }));
    expect(handlePaste).toHaveBeenCalledWith('address');
    vi.mocked(readClipboardText).mockResolvedValue('');
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(screen.queryByText('address')).toBeNull();
});
it('test_clipboard_transient_validation_recovers_after_delay', async () => {
    vi.mocked(invoke).mockRejectedValueOnce(new Error('offline')).mockResolvedValue(undefined);
    render(<ClipboardViewer handlePaste={vi.fn()} />);
    await act(async () => vi.advanceTimersByTimeAsync(4000));
    expect(invoke).toHaveBeenCalledTimes(1);
    vi.setSystemTime(Date.now() - 3600000);
    await act(async () => vi.advanceTimersByTimeAsync(6000));
    expect(screen.getByText('address')).toBeDefined();
    expect(invoke).toHaveBeenCalledTimes(2);
});
it('test_clipboard_strictmode_reads_and_validation_never_overlap', async () => {
    let resolveRead!: (value: string) => void;
    let resolveValidation!: () => void;
    vi.mocked(readClipboardText).mockReturnValueOnce(
        new Promise<string>((r) => {
            resolveRead = r;
        })
    );
    vi.mocked(invoke).mockReturnValueOnce(
        new Promise<void>((r) => {
            resolveValidation = r;
        })
    );
    const hook = render(<ClipboardViewer handlePaste={vi.fn()} />, { wrapper: StrictMode });
    await act(async () => vi.advanceTimersByTimeAsync(5000));
    expect(readClipboardText).toHaveBeenCalledTimes(1);
    await act(async () => resolveRead('address'));
    await act(async () => vi.advanceTimersByTimeAsync(5000));
    expect(readClipboardText).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledTimes(1);
    hook.unmount();
    await act(async () => resolveValidation());
    expect(vi.getTimerCount()).toBe(0);
    expect(screen.queryByText('address')).toBeNull();
});

it('test_clipboard_read_failure_recovers_unchanged_valid_text', async () => {
    render(<ClipboardViewer handlePaste={vi.fn()} />);
    await act(async () => Promise.resolve());
    expect(screen.getByText('address')).toBeDefined();
    vi.mocked(readClipboardText).mockRejectedValueOnce(new Error('busy'));
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(screen.queryByText('address')).toBeNull();
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(screen.getByText('address')).toBeDefined();
    expect(invoke).toHaveBeenCalledTimes(1);
});

it('keeps rejected clipboard text and read errors out of the preview and logs', async ({ onTestFinished }) => {
    const secret = 'fixture-private-clipboard-text';
    const log = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    onTestFinished(log.mockRestore);
    vi.mocked(readClipboardText).mockResolvedValueOnce(secret).mockRejectedValueOnce(new Error(secret));
    vi.mocked(invoke).mockRejectedValueOnce(new Error(secret));
    const view = render(<ClipboardViewer handlePaste={vi.fn()} />);
    await act(async () => vi.advanceTimersByTimeAsync(1000));
    expect(invoke).toHaveBeenCalledWith('verify_address_for_send', { address: secret });
    expect(view.container.innerHTML).not.toContain(secret);
    expect(log.mock.calls.flat().map(String).join(' ')).not.toContain(secret);
});
