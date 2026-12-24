import { useAirdropStore } from '@app/store/useAirdropStore';
import {
    BannerContent,
    ContentContainer,
    DateLabel,
    FlexWrapper,
    IconContainer,
    JoinSpaceWrapper,
    LiveBadgeText,
    LiveBadgeWrapper,
    LiveWrapper,
    Marquee,
    Title,
    TitleContainer,
} from './XSpaceBanner.style';
import { useMemo, useSyncExternalStore } from 'react';
import XSpaceSvg from '@app/components/svgs/XSpaceSvg';
import { open } from '@tauri-apps/plugin-shell';
import { isAllowedExternalUrl } from '@app/utils/externalUrl';
import { XSpaceEventType } from '@app/utils/XSpaceEventType';
import { useTranslation } from 'react-i18next';
import { formatDateForEvent } from './formatDate';
import { AnimatePresence } from 'motion/react';
import { useCrewRewardsStore } from '@app/store/useCrewRewardsStore';
import { useUIStore } from '@app/store';

/*

// testing data for xspace event banner

const testingXSpaceEvent = {
    text: 'test',
    visibilityStart: '2025-08-20T12:00:00Z',
    visibilityEnd: '2025-08-20T12:00:00Z',
    goingLive: '2025-08-20T12:00:00Z',
    link: 'https://x.com/test',
    type: XSpaceEventType.event,
};

*/

const isDateInput = (value: unknown) => typeof value === 'string' || typeof value === 'number' || value instanceof Date;

function subscribeToClock(check: () => void) {
    const interval = setInterval(check, 15_000);
    return () => clearInterval(interval);
}

const noSubscription = () => () => undefined;

const XSpaceEventBanner = () => {
    const feedEvent = useAirdropStore(({ latestXSpaceEvent: event }) => {
        if (typeof event?.text !== 'string' || !isDateInput(event.visibilityStart)) return null;
        if (event.goingLive == null) return event;
        if (!isDateInput(event.goingLive)) return null;
        if (event.type === XSpaceEventType.event && !isDateInput(event.visibilityEnd)) return null;
        return event;
    });
    const showTapplet = useUIStore((s) => s.showTapplet);
    const phase = useSyncExternalStore(feedEvent ? subscribeToClock : noSubscription, () => {
        const now = new Date();
        if (!feedEvent || !(now >= new Date(feedEvent.visibilityStart))) return 'hidden';
        if (
            feedEvent.type === XSpaceEventType.event &&
            feedEvent.goingLive != null &&
            new Date(feedEvent.goingLive) <= now &&
            now <= new Date(feedEvent.visibilityEnd)
        ) {
            return 'live';
        }
        return 'scheduled';
    });
    const visibleEvent = phase === 'hidden' ? null : feedEvent;
    const isTextTooLong = (visibleEvent?.text.length || 0) > 25;
    const { t } = useTranslation('common', { useSuspense: false });

    const isLoggedIn = useAirdropStore((s) => !!s.airdropTokens);
    const crewRewardsActive = useCrewRewardsStore((s) => s.showWidget);
    const crewRewardsMinimized = useCrewRewardsStore((s) => s.isMinimized);

    const displayedDate = useMemo(() => {
        if (visibleEvent?.goingLive == null) return null;
        const date = new Date(visibleEvent.goingLive);
        return Number.isNaN(date.getTime()) ? null : formatDateForEvent(date);
    }, [visibleEvent]);

    const link = visibleEvent?.link;
    const canOpen = isAllowedExternalUrl(link);
    const openEvent = async () => {
        if (!canOpen) return;
        try {
            await open(link);
        } catch {
            console.error('Failed to open X Space event');
        }
    };

    return (
        <AnimatePresence>
            {visibleEvent && !showTapplet && (
                <BannerContent
                    role="button"
                    aria-disabled={!canOpen}
                    tabIndex={0}
                    title={isTextTooLong ? visibleEvent.text : undefined}
                    onKeyDown={(event) => {
                        if (event.key === 'Enter' || event.key === ' ') {
                            event.preventDefault();
                            if (!event.repeat) void openEvent();
                        }
                    }}
                    onClick={openEvent}
                    $crewRewardsActive={crewRewardsActive && !showTapplet}
                    $crewRewardsMinimized={crewRewardsMinimized && crewRewardsActive && !showTapplet}
                    $isLoggedIn={isLoggedIn}
                >
                    <FlexWrapper>
                        <IconContainer>
                            <XSpaceSvg />
                        </IconContainer>
                        <ContentContainer
                            initial={{ width: 0, opacity: 0, marginLeft: 0 }}
                            animate={{ width: 'auto', marginLeft: 12, opacity: 1 }}
                            exit={{ width: 0, opacity: 0 }}
                            transition={{
                                duration: 0.5,
                                delay: 0.5,
                            }}
                        >
                            {phase === 'live' ? (
                                <LiveWrapper
                                    key="live"
                                    initial={{ opacity: 0, y: -20 }}
                                    animate={{ opacity: 1, y: 0 }}
                                    exit={{ opacity: 0, y: 20 }}
                                    transition={{ duration: 0.3 }}
                                >
                                    <LiveBadgeWrapper>
                                        <LiveBadgeText>{t('live').toUpperCase()}</LiveBadgeText>
                                    </LiveBadgeWrapper>
                                    <JoinSpaceWrapper>{t('join_the_space')}</JoinSpaceWrapper>
                                </LiveWrapper>
                            ) : (
                                <DateLabel
                                    key="date"
                                    initial={{ opacity: 0, y: -20 }}
                                    animate={{ opacity: 1, y: 0 }}
                                    exit={{ opacity: 0, y: 20 }}
                                    transition={{ duration: 0.3 }}
                                >
                                    {displayedDate ? displayedDate : t('coming_soon').toUpperCase()}
                                </DateLabel>
                            )}

                            <TitleContainer $hasTextOverflow={isTextTooLong}>
                                <Title>
                                    {isTextTooLong ? (
                                        <Marquee>
                                            {visibleEvent.text}
                                            <span aria-hidden="true"> {visibleEvent.text}</span>
                                        </Marquee>
                                    ) : (
                                        visibleEvent.text
                                    )}
                                </Title>
                            </TitleContainer>
                        </ContentContainer>
                    </FlexWrapper>
                </BannerContent>
            )}
        </AnimatePresence>
    );
};

export default XSpaceEventBanner;
