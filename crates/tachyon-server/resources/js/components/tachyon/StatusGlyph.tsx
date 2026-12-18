import type { SVGProps } from 'react';

import { cn } from '@/lib/cn';

export type StatusGlyphKind =
    | 'dashed-dot'
    | 'spinner'
    | 'check-circle'
    | 'x-circle'
    | 'slash-circle'
    | 'clock-circle'
    | 'minus-circle'
    | 'alert-triangle'
    | 'pause-circle'
    | 'info-circle'
    | 'debug-dot'
    | 'sliders';

export interface StatusGlyphProps extends Omit<SVGProps<SVGSVGElement>, 'width' | 'height'> {
    kind: StatusGlyphKind;
    size?: number;
    spin?: boolean;
}

export function StatusGlyph({ kind, size = 12, spin = false, className, ...props }: StatusGlyphProps) {
    return (
        <svg
            xmlns="http://www.w3.org/2000/svg"
            viewBox="0 0 16 16"
            width={size}
            height={size}
            fill="none"
            stroke="currentColor"
            strokeWidth="1.5"
            strokeLinecap="round"
            strokeLinejoin="round"
            aria-hidden="true"
            data-glyph={kind}
            className={cn('shrink-0', spin && 't-spin', className)}
            {...props}
        >
            {kind === 'dashed-dot' && (
                <>
                    <circle cx="8" cy="8" r="6" strokeDasharray="2.5 2.5" />
                    <circle cx="8" cy="8" r="1.5" fill="currentColor" stroke="none" />
                </>
            )}
            {kind === 'spinner' && (
                <>
                    <circle cx="8" cy="8" r="6" strokeOpacity="0.24" />
                    <path d="M8 2a6 6 0 0 1 6 6" />
                </>
            )}
            {kind === 'check-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="M5.5 8.2 7.2 9.9 10.7 6.3" />
                </>
            )}
            {kind === 'x-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="m5.8 5.8 4.4 4.4M10.2 5.8l-4.4 4.4" />
                </>
            )}
            {kind === 'slash-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="m4.2 11.8 7.6-7.6" />
                </>
            )}
            {kind === 'clock-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="M8 4.8V8l2.2 1.6" />
                </>
            )}
            {kind === 'minus-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="M5.2 8h5.6" />
                </>
            )}
            {kind === 'alert-triangle' && (
                <>
                    <path d="M7.15 2.6a1 1 0 0 1 1.7 0l5.1 8.9A1 1 0 0 1 13.1 13H2.9a1 1 0 0 1-.85-1.5l5.1-8.9Z" />
                    <path d="M8 6.2v3" />
                    <circle cx="8" cy="11.1" r="0.7" fill="currentColor" stroke="none" />
                </>
            )}
            {kind === 'pause-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="M6.4 5.6v4.8M9.6 5.6v4.8" />
                </>
            )}
            {kind === 'info-circle' && (
                <>
                    <circle cx="8" cy="8" r="6" />
                    <path d="M8 7.4v3.4" />
                    <circle cx="8" cy="5.2" r="0.75" fill="currentColor" stroke="none" />
                </>
            )}
            {kind === 'debug-dot' && (
                <>
                    <rect x="2.5" y="2.5" width="11" height="11" rx="2.5" />
                    <path d="m5.5 6.3 2 1.7-2 1.7M8.8 9.7h1.9" />
                </>
            )}
            {kind === 'sliders' && (
                <>
                    <path d="M3 5h10M3 11h10" />
                    <circle cx="6" cy="5" r="1.4" fill="currentColor" stroke="none" />
                    <circle cx="10.5" cy="11" r="1.4" fill="currentColor" stroke="none" />
                </>
            )}
        </svg>
    );
}
