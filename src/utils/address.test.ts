import { describe, it, expect } from 'vitest';
import { isAddress } from './address';

// The four checksummed reference addresses from EIP-55.
const EIP55_ADDRESSES = [
    '0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed',
    '0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359',
    '0xdbF03B407c01E7cD3CBea99509d93f8DDDC8C6FB',
    '0xD1220A0cf47c7B9Be7A2E6BA89F429762e7b9aDb',
];

const flipCase = (c: string) => (c === c.toLowerCase() ? c.toUpperCase() : c.toLowerCase());

describe('isAddress', () => {
    describe.each(EIP55_ADDRESSES)('%s', (address) => {
        const hex = address.slice(2);

        it('accepts the checksummed form', () => {
            expect(isAddress(address)).toBe(true);
        });

        it('accepts the all-lowercase form', () => {
            expect(isAddress(`0x${hex.toLowerCase()}`)).toBe(true);
        });

        it('accepts the all-uppercase form', () => {
            expect(isAddress(`0x${hex.toUpperCase()}`)).toBe(true);
        });

        it('accepts the checksummed form without the 0x prefix', () => {
            expect(isAddress(hex)).toBe(true);
        });

        it('rejects the address with one letter flipped from its checksum case', () => {
            const i = [...hex].findIndex((c) => /[a-fA-F]/.test(c));
            const flipped = `0x${hex.slice(0, i)}${flipCase(hex[i])}${hex.slice(i + 1)}`;
            expect(isAddress(flipped)).toBe(false);
        });
    });

    it('accepts lowercase and uppercase forms without the 0x prefix', () => {
        const hex = EIP55_ADDRESSES[0].slice(2);
        expect(isAddress(hex.toLowerCase())).toBe(true);
        expect(isAddress(hex.toUpperCase())).toBe(true);
    });

    it.each([undefined, null, 42, {}, [], true])('rejects the non-string %s', (value) => {
        expect(isAddress(value)).toBe(false);
    });

    it('rejects an empty string and a bare prefix', () => {
        expect(isAddress('')).toBe(false);
        expect(isAddress('0x')).toBe(false);
    });

    it('rejects an address that is one character short', () => {
        expect(isAddress(EIP55_ADDRESSES[0].toLowerCase().slice(0, -1))).toBe(false);
    });

    it('rejects an address that is one character too long', () => {
        expect(isAddress(`${EIP55_ADDRESSES[0].toLowerCase()}0`)).toBe(false);
    });

    it('rejects non-hex characters', () => {
        expect(isAddress(`0x${'g'.repeat(40)}`)).toBe(false);
        expect(isAddress(`0x${'0'.repeat(39)}z`)).toBe(false);
    });

    it('rejects surrounding whitespace and an uppercase 0X prefix', () => {
        const lower = EIP55_ADDRESSES[0].toLowerCase();
        expect(isAddress(` ${lower}`)).toBe(false);
        expect(isAddress(`0X${lower.slice(2)}`)).toBe(false);
    });
});
