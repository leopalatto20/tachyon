export type AnsiTone = 'red' | 'green' | 'yellow' | 'blue' | 'magenta' | 'cyan' | 'dim' | null;

export interface AnsiSegment {
    text: string;
    tone: AnsiTone;
    bold: boolean;
}

const ESC = String.fromCharCode(0x1b);
const ANSI_SGR_PATTERN = new RegExp(`${ESC}\\[([0-9;]*)m`, 'g');

function codeToTone(code: number): AnsiTone | undefined {
    switch (code) {
        case 31:
        case 91:
            return 'red';
        case 32:
        case 92:
            return 'green';
        case 33:
        case 93:
            return 'yellow';
        case 34:
        case 94:
            return 'blue';
        case 35:
        case 95:
            return 'magenta';
        case 36:
        case 96:
            return 'cyan';
        case 2:
        case 90:
            return 'dim';
        case 37:
        case 39:
        case 97:
            return null;
        default:
            return undefined;
    }
}

export function parseAnsiLine(input: string): AnsiSegment[] {
    if (!input.includes(`${ESC}[`)) {
        return input.length > 0 ? [{ text: input, tone: null, bold: false }] : [];
    }

    const segments: AnsiSegment[] = [];
    let tone: AnsiTone = null;
    let bold = false;
    let lastIndex = 0;

    ANSI_SGR_PATTERN.lastIndex = 0;
    let match = ANSI_SGR_PATTERN.exec(input);
    while (match !== null) {
        if (match.index > lastIndex) {
            segments.push({ text: input.slice(lastIndex, match.index), tone, bold });
        }

        const rawCodes = match[1] ?? '';
        const codes = rawCodes === '' ? [0] : rawCodes.split(';').map((part) => Number.parseInt(part, 10));

        for (const code of codes) {
            if (Number.isNaN(code) || code === 0) {
                tone = null;
                bold = false;
            } else if (code === 1) {
                bold = true;
            } else if (code === 22) {
                bold = false;
                if (tone === 'dim') {
                    tone = null;
                }
            } else {
                const nextTone = codeToTone(code);
                if (nextTone !== undefined) {
                    tone = nextTone;
                }
            }
        }

        lastIndex = ANSI_SGR_PATTERN.lastIndex;
        match = ANSI_SGR_PATTERN.exec(input);
    }

    if (lastIndex < input.length) {
        segments.push({ text: input.slice(lastIndex), tone, bold });
    }

    return segments;
}

export function stripAnsi(input: string): string {
    if (!input.includes(`${ESC}[`)) {
        return input;
    }
    return input.replace(ANSI_SGR_PATTERN, '');
}

export function ansiToneClass(tone: AnsiTone): string | undefined {
    switch (tone) {
        case 'red':
            return 'text-[var(--t-ansi-red)]';
        case 'green':
            return 'text-[var(--t-ansi-green)]';
        case 'yellow':
            return 'text-[var(--t-ansi-yellow)]';
        case 'blue':
            return 'text-[var(--t-ansi-blue)]';
        case 'magenta':
            return 'text-[var(--t-ansi-magenta)]';
        case 'cyan':
            return 'text-[var(--t-ansi-cyan)]';
        case 'dim':
            return 'text-[var(--t-ansi-dim)]';
        default:
            return undefined;
    }
}
