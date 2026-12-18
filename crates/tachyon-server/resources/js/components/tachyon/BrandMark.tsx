import type { SVGProps } from 'react';

import { cn } from '@/lib/cn';

export interface BrandMarkProps extends Omit<SVGProps<SVGSVGElement>, 'width' | 'height'> {
    size?: number;
    decorative?: boolean;
}

export function BrandMark({ size = 24, decorative = false, className, ...props }: BrandMarkProps) {
    const accessibilityProps = decorative
        ? { 'aria-hidden': true as const }
        : { role: 'img' as const, 'aria-label': props['aria-label'] ?? 'Tachyon' };

    return (
        <svg
            xmlns="http://www.w3.org/2000/svg"
            viewBox="0 0 128 128"
            width={size}
            height={size}
            fill="none"
            className={cn('shrink-0', className)}
            {...accessibilityProps}
            {...props}
        >
            <rect width="128" height="128" rx="24" fill="#050505" />
            <path d="M32 35 H65 L75 44.5 L55 54 H27 Z" fill="#FFFFFF" />
            <path d="M71 35 H92 L101 44.5 L92 54 H77 L80 44.5 Z" fill="#FFFFFF" />
            <path d="M55 59 L76 48.5 L63 94 H44 Z" fill="#10B981" />
        </svg>
    );
}
