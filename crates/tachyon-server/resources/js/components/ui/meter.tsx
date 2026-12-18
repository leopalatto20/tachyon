import {
    Meter as BaseMeter,
    MeterIndicator as BaseMeterIndicator,
    MeterLabel as BaseMeterLabel,
    MeterTrack as BaseMeterTrack,
    MeterValue as BaseMeterValue,
} from '@ui-sdk/react/meter';
import { createContext, useContext, type ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';
import type { SemanticTone } from '@/types';

export type UtilizationTone = 'ok' | 'warn' | 'err';

export function getUtilizationTone(percent: number): UtilizationTone {
    if (percent >= 85) {
        return 'err';
    }
    if (percent >= 70) {
        return 'warn';
    }
    return 'ok';
}

const MeterToneContext = createContext<SemanticTone>('ok');

export type MeterProps = ComponentProps<typeof BaseMeter> & {
    tone?: SemanticTone;
    thresholdTone?: boolean;
};

export function Meter({
    value,
    min = 0,
    max = 100,
    tone,
    thresholdTone = true,
    className,
    children,
    ...props
}: MeterProps) {
    const clampedPercent = max > min ? Math.max(0, Math.min(100, ((value - min) / (max - min)) * 100)) : 0;
    const resolvedTone: SemanticTone = tone ?? (thresholdTone ? getUtilizationTone(clampedPercent) : 'ok');

    return (
        <MeterToneContext.Provider value={resolvedTone}>
            <BaseMeter
                value={value}
                min={min}
                max={max}
                data-tone={resolvedTone}
                {...props}
                className={mergePartClassName('flex flex-col gap-1.5', className)}
            >
                {children}
            </BaseMeter>
        </MeterToneContext.Provider>
    );
}

export function MeterLabel({ className, ...props }: ComponentProps<typeof BaseMeterLabel>) {
    return (
        <BaseMeterLabel
            {...props}
            className={mergePartClassName('text-[11.5px] leading-4 font-medium text-ink-soft', className)}
        />
    );
}

export function MeterValue({ className, ...props }: ComponentProps<typeof BaseMeterValue>) {
    const tone = useContext(MeterToneContext);
    return (
        <BaseMeterValue
            data-tone={tone}
            {...props}
            className={mergePartClassName(
                'font-mono text-[13px] leading-[18px] font-semibold tracking-[-0.02em] t-tabular data-[tone=ok]:text-ok data-[tone=warn]:text-warn data-[tone=err]:text-err data-[tone=info]:text-info data-[tone=drain]:text-drain data-[tone=muted]:text-muted',
                className,
            )}
        />
    );
}

export function MeterTrack({ className, ...props }: ComponentProps<typeof BaseMeterTrack>) {
    return (
        <BaseMeterTrack
            {...props}
            className={mergePartClassName(
                'relative h-1.5 w-full overflow-hidden rounded-full bg-control border border-border-subtle',
                className,
            )}
        />
    );
}

export function MeterIndicator({ className, ...props }: ComponentProps<typeof BaseMeterIndicator>) {
    const tone = useContext(MeterToneContext);
    return (
        <BaseMeterIndicator
            data-tone={tone}
            {...props}
            className={mergePartClassName(
                'h-full rounded-full transition-[width,background-color] duration-150 ease-[var(--ease-ui)] data-[tone=ok]:bg-ok data-[tone=warn]:bg-warn data-[tone=err]:bg-err data-[tone=info]:bg-info data-[tone=drain]:bg-drain data-[tone=muted]:bg-muted motion-reduce:transition-none',
                className,
            )}
        />
    );
}
