/**
 * The origin an embedded iframe will speak from, derived from the URL we pointed it at.
 * Returns `null` when the source is empty or cannot be parsed (including opaque `null`
 * origins), in which case no message channel with that iframe may be trusted.
 */
export function getIframeOrigin(source: string | null | undefined): string | null {
    if (!source) return null;

    try {
        const { origin } = new URL(source, window.location.href);
        return origin && origin !== 'null' ? origin : null;
    } catch {
        return null;
    }
}

export const DEFAULT_SWAPS_URL = 'https://tari.com/swaps';
const ALLOWED_SWAP_ORIGINS: readonly string[] = ['https://tari.com'];

/**
 * Checks whether an origin belongs to the static swap iframe allowlist.
 * Pinning postMessage verification to this static list prevents a compromised or
 * misconfigured `/swaps/url` response from authorising an arbitrary origin to
 * trigger swap confirmation, approval or WalletConnect dialogs.
 */
export function isAllowedSwapOrigin(origin: unknown): origin is string {
    if (typeof origin !== 'string') return false;
    return ALLOWED_SWAP_ORIGINS.includes(origin);
}

function hasEmbeddedCredentials(parsed: URL): boolean {
    return Boolean(parsed.username || parsed.password);
}

/**
 * Extracts the origin of a candidate swap URL when it uses `https:`, carries no
 * embedded credentials, and matches `ALLOWED_SWAP_ORIGINS`. Returns `null` otherwise.
 */
export function getAllowedSwapOrigin(candidate: unknown): string | null {
    if (typeof candidate !== 'string' || !candidate) return null;

    try {
        const parsed = new URL(candidate);
        if (parsed.protocol !== 'https:' || hasEmbeddedCredentials(parsed)) {
            return null;
        }
        return isAllowedSwapOrigin(parsed.origin) ? parsed.origin : null;
    } catch {
        return null;
    }
}

/**
 * Validates the swap iframe URL returned by `GET /swaps/url` against the static
 * HTTPS origin allowlist, falling back to `DEFAULT_SWAPS_URL` on any mismatch.
 */
export function resolveSwapIframeUrl(candidate: unknown): string {
    if (!getAllowedSwapOrigin(candidate)) {
        console.warn('Rejected untrusted swaps URL, falling back to default swaps URL');
        return DEFAULT_SWAPS_URL;
    }
    return candidate as string;
}
