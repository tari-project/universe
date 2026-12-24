import { Profiler } from 'react';
import { afterEach, describe, it, expect, vi } from 'vitest';
import { act, fireEvent, render, screen } from '@app/test/test-utils';
import { formatDateForEvent } from './formatDate';
import XSpaceEventBanner from './XSpaceBanner';
import { useAirdropStore } from '@app/store/useAirdropStore';
import { XSpaceEventType } from '@app/utils/XSpaceEventType';
import { open } from '@tauri-apps/plugin-shell';

vi.mock('@tauri-apps/plugin-shell', () => ({ open: vi.fn() }));
vi.mock('@tauri-apps/api/window', () => ({
    getCurrentWindow: () => ({ isMinimized: vi.fn().mockResolvedValue(false) }),
}));

describe('X Space banner access', () => {
    const currentEvent = {
        id: 'current',
        isVisible: true,
        text: 'Current event',
        link: 'https://x.com/test',
        visibilityStart: new Date('2020-01-01'),
        visibilityEnd: new Date('2099-01-01'),
        type: XSpaceEventType.event,
    };

    afterEach(() => {
        vi.useRealTimers();
        vi.restoreAllMocks();
    });

    it.each(['{"visibilityStart":"2020-01-01"}', '{"text":"Event","visibilityStart":{"toString":null}}'])(
        'ignores malformed feed data %s',
        (data) => {
            useAirdropStore.setState({ latestXSpaceEvent: JSON.parse(data) });
            render(<XSpaceEventBanner />);
            expect(screen.queryByRole('button')).not.toBeInTheDocument();
        }
    );

    it('never exposes a future event when it replaces a visible one', () => {
        useAirdropStore.setState({ latestXSpaceEvent: currentEvent });
        const titles: string[] = [];
        render(
            <Profiler id="banner" onRender={() => titles.push(screen.queryByRole('button')?.textContent ?? '')}>
                <XSpaceEventBanner />
            </Profiler>
        );
        act(() =>
            useAirdropStore.setState({
                latestXSpaceEvent: {
                    ...currentEvent,
                    id: 'next',
                    text: 'Next event',
                    visibilityStart: currentEvent.visibilityEnd,
                },
            })
        );
        expect(titles.join(' ')).toContain('Current event');
        expect(titles.join(' ')).not.toContain('Next event');
    });

    it('updates at the visibility and live boundaries without rendering on idle ticks', () => {
        vi.useFakeTimers();
        vi.setSystemTime(0);
        const event = {
            ...currentEvent,
            text: 'Scheduled event',
            visibilityStart: new Date(15_000),
            goingLive: new Date(45_000),
            visibilityEnd: new Date(60_000),
        };
        useAirdropStore.setState({ latestXSpaceEvent: event });
        const commit = vi.fn();
        render(
            <Profiler id="banner" onRender={commit}>
                <XSpaceEventBanner />
            </Profiler>
        );
        expect(screen.queryByRole('button')).not.toBeInTheDocument();
        act(() => vi.advanceTimersByTime(15_000));
        expect(screen.getByRole('button')).toHaveAccessibleName(/Scheduled event/);
        expect(screen.getByRole('button')).not.toHaveAttribute('title');
        commit.mockClear();
        act(() => vi.advanceTimersByTime(15_000));
        expect(commit).not.toHaveBeenCalled();
        act(() => vi.advanceTimersByTime(15_000));
        expect(screen.getByRole('button')).toHaveAccessibleName(/live/i);
    });

    it('test_long_title_idle_marquee_is_paused_and_banner_is_keyboard_accessible', async () => {
        const title = 'A very long X Space title that should remain available to everyone';
        const event = { ...currentEvent, text: title, goingLive: currentEvent.visibilityEnd };
        useAirdropStore.setState({ latestXSpaceEvent: event });
        render(<XSpaceEventBanner />);
        const banner = screen.getByRole('button', { name: `${formatDateForEvent(event.goingLive)} ${title}` });
        expect(banner).toHaveAttribute('tabindex', '0');
        expect(banner).toHaveAttribute('title', title);
        const marquee = screen.getByText(title, { selector: 'span:not([aria-hidden])' });
        expect(getComputedStyle(marquee).animation).not.toContain('infinite');
        expect(marquee.querySelector('[aria-hidden="true"]')).toHaveStyle({ visibility: 'hidden' });
        const animationRule = Array.from(document.styleSheets)
            .flatMap((sheet) => Array.from(sheet.cssRules))
            .find((rule) => rule.cssText.includes('animation:') && rule.cssText.includes('infinite'));
        expect(animationRule?.cssText).toContain(':hover');
        expect(animationRule?.cssText).toContain(':focus-visible');
        act(() => useAirdropStore.setState({ latestXSpaceEvent: { ...event, goingLive: new Date(NaN) } }));
        expect(banner).toHaveAccessibleName(/coming_soon/i);
        act(() => useAirdropStore.setState({ latestXSpaceEvent: { ...event, goingLive: JSON.parse('0') } }));
        expect(banner).toHaveAccessibleName(/live/i);
        const live = { ...event, goingLive: event.visibilityStart };
        act(() => useAirdropStore.setState({ latestXSpaceEvent: live }));
        expect(banner).toHaveAccessibleName(/live/i);
        const link = { ...live, type: XSpaceEventType.link };
        act(() => useAirdropStore.setState({ latestXSpaceEvent: link }));
        expect(banner).toHaveAccessibleName(`${formatDateForEvent(live.goingLive)} ${title}`);
        fireEvent.focus(banner);
        fireEvent.keyDown(banner, { key: 'Enter' });
        fireEvent.keyDown(banner, { key: ' ' });
        fireEvent.keyDown(banner, { key: ' ', repeat: true });
        const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
        vi.mocked(open).mockRejectedValueOnce('https://x.com/test?token=fixture-secret');
        await act(async () => {
            fireEvent.click(banner);
        });
        expect(error).toHaveBeenCalledWith('Failed to open X Space event');
        expect(JSON.stringify(error.mock.calls)).not.toContain('fixture-secret');
        expect(open).toHaveBeenCalledTimes(3);
        expect(open).toHaveBeenCalledWith('https://x.com/test');
        act(() => useAirdropStore.setState({ latestXSpaceEvent: { ...link, link: 'file:///tmp/event' } }));
        expect(banner).toHaveAttribute('aria-disabled', 'true');
        expect(banner).toHaveAttribute('tabindex', '0');
        fireEvent.keyDown(banner, { key: 'Enter' });
        fireEvent.keyDown(banner, { key: ' ' });
        fireEvent.click(banner);
        expect(open).toHaveBeenCalledTimes(3);
    });
});
