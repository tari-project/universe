import { render } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type * as I18next from 'i18next';
import { i18nInterpolation } from './i18initializer.ts';

const resources = {
    en: {
        settings: {
            l2: { 'indexer-error': 'Invalid indexer URL: {{reason}}' },
        },
    },
};

const reason = 'indexer could not be reached at https://indexer-qa.invalid/: error sending request';

async function translator(interpolation?: I18next.InterpolationOptions) {
    const { createInstance } = await vi.importActual<typeof I18next>('i18next');
    const instance = createInstance();
    await instance.init({ lng: 'en', ns: ['settings'], defaultNS: 'settings', resources, interpolation });
    return instance.t;
}

describe('i18n interpolation', () => {
    it('keeps slashes in interpolated backend errors', async () => {
        const t = await translator(i18nInterpolation);

        expect(t('l2.indexer-error', { reason })).toBe(`Invalid indexer URL: ${reason}`);
    });

    it('would show HTML entities with the i18next default escaping', async () => {
        const t = await translator();

        expect(t('l2.indexer-error', { reason })).toContain('https:&#x2F;&#x2F;indexer-qa.invalid&#x2F;');
    });

    it('still renders interpolated markup as text', async () => {
        const t = await translator(i18nInterpolation);
        const markup = '<img src=x onerror="alert(1)"> & "quotes"';

        const { container } = render(<p>{t('l2.indexer-error', { reason: markup })}</p>);

        expect(container.querySelector('img')).toBeNull();
        expect(container.textContent).toBe(`Invalid indexer URL: ${markup}`);
    });
});
