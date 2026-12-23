import { describe, expect, it } from 'vitest';
import { render, screen } from '@app/test/test-utils';
import { TextButton } from './TextButton.tsx';

describe('TextButton', () => {
    it('is a plain button unless told otherwise, so it never submits a form by accident', () => {
        render(<TextButton>skip</TextButton>);
        expect(screen.getByRole('button')).toHaveAttribute('type', 'button');
    });

    it('keeps an explicit type', () => {
        render(<TextButton type="reset">skip</TextButton>);
        expect(screen.getByRole('button')).toHaveAttribute('type', 'reset');
    });
});
