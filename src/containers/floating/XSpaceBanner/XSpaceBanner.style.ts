import * as m from 'motion/react-m';
import styled, { css, keyframes } from 'styled-components';

const marqueeScroll = keyframes`
    0% {
        transform: translateX(0);
    }
    100% {
        transform: translateX(-50%);
    }
`;

export const BannerContent = styled(m.div)<{
    $crewRewardsActive: boolean;
    $isLoggedIn: boolean;
    $crewRewardsMinimized: boolean;
}>`
    position: fixed;
    top: 16px;
    right: 20px;

    z-index: 2;
    display: flex;
    align-items: center;
    padding: 8px 10px;
    border-radius: 15px;
    max-width: 243px;
    height: 54px;
    background-color: #000;
    color: #fff;
    cursor: pointer;
    pointer-events: all;

    &[aria-disabled='true'] {
        cursor: default;
    }
    &:hover:not([aria-disabled='true']) {
        transform: scale(1.05);
    }
    &:focus-visible {
        outline: 2px solid #fff;
        outline-offset: -4px;
    }
    transition: all 0.2s ease-in-out;

    ${({ $crewRewardsActive }) =>
        $crewRewardsActive &&
        css`
            top: 138px;
            right: 12px;
        `}

    ${({ $isLoggedIn, $crewRewardsActive }) =>
        !$isLoggedIn &&
        $crewRewardsActive &&
        css`
            top: 296px;
            right: 12px;
        `}

    ${({ $crewRewardsMinimized }) =>
        $crewRewardsMinimized &&
        css`
            top: 64px;
            right: 12px;
        `}
`;

export const FlexWrapper = styled(m.div)`
    display: flex;
    align-items: center;
    overflow: hidden;
`;

export const IconContainer = styled(m.div)`
    display: flex;
    align-items: center;
    justify-content: center;
    align-self: center;
    background-color: white;
    border-radius: 8px;
    min-width: 38px;
    height: 38px;
`;

export const DateLabel = styled(m.span)`
    color: #ffffffb2;
    font-family: Poppins, sans-serif;
    font-weight: 500;
    font-size: 11px;
    line-height: 17px;
    letter-spacing: 1%;
`;

export const ContentContainer = styled(m.div)`
    display: flex;
    gap: 2px;
    flex-direction: column;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
`;

export const TitleContainer = styled(m.div)<{ $hasTextOverflow: boolean }>`
    display: flex;
    align-items: center;
    justify-content: space-evenly;
    row-gap: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
    position: relative;
    ${({ $hasTextOverflow }) =>
        $hasTextOverflow &&
        css`
            &::before,
            &::after {
                content: '';
                position: absolute;
                top: 0;
                bottom: 0;
                width: 20px;
                z-index: 2;
                pointer-events: none;
            }
            ${BannerContent}:hover &::before, ${BannerContent}:focus-visible &::before {
                left: 0;
                background: linear-gradient(to right, rgba(0, 0, 0, 1) 0%, rgba(0, 0, 0, 0) 100%);
            }
            &::after {
                right: 0;
                background: linear-gradient(to left, rgba(0, 0, 0, 1) 0%, rgba(0, 0, 0, 0) 100%);
            }
        `}
`;

export const Title = styled(m.span)`
    display: inline-block;
    white-space: nowrap;
    max-width: 168px;
    min-width: 100px;
    width: 100%;
    font-family: Poppins, sans-serif;
    font-weight: 500;
    font-size: 12px;
    line-height: 17px;
    letter-spacing: 1%;
`;

export const Marquee = styled.span`
    display: inline-block;
    & > span {
        visibility: hidden;
    }
    ${BannerContent}:hover &, ${BannerContent}:focus-visible & {
        animation: ${marqueeScroll} 10s linear 1s infinite;
        & > span {
            visibility: visible;
        }
    }
`;

export const LiveBadgeWrapper = styled(m.div)`
    display: flex;
    justify-content: space-evenly;
    align-items: center;
    background-color: #ef4444;
    padding: 1px 7px;
    border-radius: 12px;
    gap: 12px;
`;

export const LiveBadgeText = styled(m.div)`
    font-family: Poppins, sans-serif;
    font-weight: 600;
    font-size: 10px;
    line-height: 17px;
    letter-spacing: 1%;
`;

export const LiveWrapper = styled(m.div)`
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    row-gap: 12px;
    column-gap: 12px;
`;

export const JoinSpaceWrapper = styled(m.div)`
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 12px;
    border-radius: 30px;
    border: 1px solid #ffffff33;
    padding: 0 5px;
    font-weight: 600;
    font-size: 10px;
    line-height: 17px;
    letter-spacing: 1%;
`;
