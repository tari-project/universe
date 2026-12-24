import { keccak_256 } from '@noble/hashes/sha3.js';

const HEX_ADDRESS = /^(0x)?[0-9a-fA-F]{40}$/;

// Ethereum hex address check, same rules as ethers v6 isAddress for hex input. All-lowercase or
// all-uppercase is accepted as is; mixed case must match the EIP-55 checksum.
export function isAddress(value: unknown): boolean {
    if (typeof value !== 'string' || !HEX_ADDRESS.test(value)) return false;
    const hex = value.slice(-40);
    const lower = hex.toLowerCase();
    if (hex === lower || hex === hex.toUpperCase()) return true;

    // EIP-55: a letter is uppercase when the matching nibble of keccak_256(lowercase hex) is >= 8.
    const hash = keccak_256(new TextEncoder().encode(lower));
    for (let i = 0; i < 40; i++) {
        const nibble = (hash[i >> 1] >> (i % 2 === 0 ? 4 : 0)) & 0xf;
        const expected = nibble >= 8 ? lower[i].toUpperCase() : lower[i];
        if (hex[i] !== expected) return false;
    }
    return true;
}
