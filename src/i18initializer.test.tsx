import { describe, expect, it, vi } from 'vitest';
import i18next, { type InitOptions } from 'i18next';
import { render } from '@app/test/test-utils';
import './i18initializer';

// i18next is stubbed in the test setup, so the stub's init call holds the app's options.
const i18nOptions = vi.mocked(i18next.init).mock.calls[0][0] as InitOptions;
const { createInstance } = await vi.importActual<typeof import('i18next')>('i18next');

const translator = async () => {
    const i18n = createInstance();
    await i18n.init({
        ...i18nOptions,
        backend: undefined,
        resources: { en: { settings: { 'indexer-error': 'Invalid indexer URL: {{reason}}' } } },
    });
    return i18n.getFixedT('en', 'settings');
};

describe('i18n init options', () => {
    it('leaves interpolated values unescaped so React does the only escaping', async () => {
        const t = await translator();
        const reason = 'indexer could not be reached at https://indexer-qa.invalid/: error sending request';

        const text = t('indexer-error', { reason });

        expect(text).toBe(`Invalid indexer URL: ${reason}`);
        expect(text).not.toContain('&#x2F;');
    });

    it('still renders hostile interpolated values as inert text', async () => {
        const t = await translator();
        const reason = '<img src=x onerror="alert(1)"> & "quotes"';

        const { container } = render(<p>{t('indexer-error', { reason })}</p>);

        expect(container.querySelector('img')).toBeNull();
        expect(container.textContent).toBe(`Invalid indexer URL: ${reason}`);
    });
});
