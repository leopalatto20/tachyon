import { describe, expect, it } from 'vite-plus/test';

import { ansiToneClass, parseAnsiLine, stripAnsi } from '@/lib/ansi';

const ESC = String.fromCharCode(0x1b);

describe('ansi', () => {
    it('returns plain text as a single neutral segment', () => {
        expect(parseAnsiLine('cargo test --workspace')).toEqual([
            { text: 'cargo test --workspace', tone: null, bold: false },
        ]);
    });

    it('parses ANSI SGR colors, bold, dim, and reset sequences', () => {
        const line = `${ESC}[1;31merror[E0308]${ESC}[0m: ${ESC}[32mok${ESC}[2m dim${ESC}[0m`;
        expect(parseAnsiLine(line)).toEqual([
            { text: 'error[E0308]', tone: 'red', bold: true },
            { text: ': ', tone: null, bold: false },
            { text: 'ok', tone: 'green', bold: false },
            { text: ' dim', tone: 'dim', bold: false },
        ]);
        expect(stripAnsi(line)).toBe('error[E0308]: ok dim');
    });

    it('maps tones to theme-adaptive CSS variables', () => {
        expect(ansiToneClass('red')).toBe('text-[var(--t-ansi-red)]');
        expect(ansiToneClass('cyan')).toBe('text-[var(--t-ansi-cyan)]');
        expect(ansiToneClass(null)).toBeUndefined();
    });
});
