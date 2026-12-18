import { useCallback, useEffect, useState } from 'react';

import {
    AlertDialog,
    AlertDialogBackdrop,
    AlertDialogClose,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogTitle,
    AlertDialogTrigger,
    Field,
    FieldDescription,
    FieldError,
    FieldLabel,
    NumberInput,
    NumberInputControl,
    NumberInputDecrement,
    NumberInputGroup,
    NumberInputIncrement,
    SegmentedControl,
    SegmentedControlIndicator,
    SegmentedControlItem,
    toast,
} from '@/components/ui';
import { pruneCache } from '@/lib/api';
import { formatBytes } from '@/lib/format';
import type { CachePruneResponse } from '@/types';

export type PrunePreset = 'default' | 'half' | 'clear' | 'custom';

const BYTES_PER_MIB = 1024 * 1024;

export interface CachePruneDialogProps {
    open: boolean;
    onOpenChange: (open: boolean) => void;
    totalBytes: number;
    targetBytes: number;
    maxBytes: number;
    disabled?: boolean;
    onPruned: (result: CachePruneResponse) => void;
}

export function CachePruneDialog({
    open,
    onOpenChange,
    totalBytes,
    targetBytes,
    maxBytes,
    disabled = false,
    onPruned,
}: CachePruneDialogProps) {
    const defaultCustomMiB = Math.max(0, Math.round(targetBytes / BYTES_PER_MIB));
    const [preset, setPreset] = useState<PrunePreset>('default');
    const [customMiB, setCustomMiB] = useState<number | null>(defaultCustomMiB);
    const [submitting, setSubmitting] = useState(false);

    useEffect(() => {
        if (open) {
            setPreset('default');
            setCustomMiB(Math.max(0, Math.round(targetBytes / BYTES_PER_MIB)));
        }
    }, [open, targetBytes]);

    const halfBytes = Math.floor(totalBytes / 2);
    const isCustomInvalid = preset === 'custom' && (customMiB === null || !Number.isFinite(customMiB) || customMiB < 0);

    const resolvedOverrideBytes: number | null =
        preset === 'default'
            ? null
            : preset === 'half'
              ? halfBytes
              : preset === 'clear'
                ? 0
                : customMiB !== null && Number.isFinite(customMiB) && customMiB >= 0
                  ? Math.round(customMiB * BYTES_PER_MIB)
                  : null;

    const previewTargetText =
        preset === 'default'
            ? `${formatBytes(targetBytes)} (default low-water target)`
            : preset === 'half'
              ? `${formatBytes(halfBytes)} (50% of current)`
              : preset === 'clear'
                ? '0 B (evict all committed entries)'
                : isCustomInvalid
                  ? 'Enter a non-negative MiB value'
                  : `${formatBytes(resolvedOverrideBytes ?? 0)} (${customMiB} MiB)`;

    const handlePrune = useCallback(async () => {
        if (isCustomInvalid || submitting) {
            return;
        }
        setSubmitting(true);
        try {
            const result = await pruneCache({ max_bytes_override: resolvedOverrideBytes });
            toast.success(
                `Pruned ${result.evicted_entries} ${result.evicted_entries === 1 ? 'entry' : 'entries'} (${formatBytes(result.evicted_bytes)} freed) · ${formatBytes(result.remaining_committed_bytes)} remaining`,
            );
            onPruned(result);
        } catch (err) {
            toast.error(err instanceof Error ? err.message : 'Failed to prune NVMe cache');
        } finally {
            setSubmitting(false);
        }
    }, [isCustomInvalid, submitting, resolvedOverrideBytes, onPruned]);

    return (
        <AlertDialog open={open} onOpenChange={onOpenChange}>
            <AlertDialogTrigger
                disabled={disabled || submitting}
                className="h-8 border-warn-border bg-warn-bg px-3 text-[12px] text-warn hover:brightness-110"
            >
                {submitting ? 'Pruning…' : 'Prune Cache'}
            </AlertDialogTrigger>
            <AlertDialogBackdrop />
            <AlertDialogContent className="w-[min(520px,calc(100vw-2rem))]">
                <AlertDialogTitle>Prune NVMe cache</AlertDialogTitle>
                <AlertDialogDescription>
                    Evict least-recently-used committed cache entries, expire stale pending uploads, and remove orphan
                    files on disk.
                </AlertDialogDescription>

                <div className="mt-4 flex flex-col gap-3">
                    <div className="flex flex-col gap-1.5">
                        <span className="text-[12px] leading-4 font-medium text-ink">Prune target</span>
                        <SegmentedControl<PrunePreset>
                            aria-label="Cache prune target preset"
                            value={preset}
                            onValueChange={(value) => {
                                if (value) {
                                    setPreset(value);
                                }
                            }}
                            className="w-full flex-wrap"
                        >
                            <SegmentedControlIndicator />
                            <SegmentedControlItem value="default" className="flex-1">
                                Default target
                            </SegmentedControlItem>
                            <SegmentedControlItem value="half" className="flex-1">
                                50% of current
                            </SegmentedControlItem>
                            <SegmentedControlItem value="clear" className="flex-1">
                                Clear all (0 B)
                            </SegmentedControlItem>
                            <SegmentedControlItem value="custom" className="flex-1">
                                Custom (MiB)
                            </SegmentedControlItem>
                        </SegmentedControl>
                    </div>

                    {preset === 'custom' ? (
                        <Field invalid={isCustomInvalid}>
                            <FieldLabel>Custom max size (MiB)</FieldLabel>
                            <NumberInput
                                value={customMiB}
                                onValueChange={(value) => setCustomMiB(value)}
                                min={0}
                                step={64}
                                aria-label="Custom max cache size in MiB"
                            >
                                <NumberInputGroup>
                                    <NumberInputDecrement aria-label="Decrease MiB">−</NumberInputDecrement>
                                    <NumberInputControl placeholder="0" />
                                    <NumberInputIncrement aria-label="Increase MiB">+</NumberInputIncrement>
                                </NumberInputGroup>
                            </NumberInput>
                            {isCustomInvalid ? (
                                <FieldError>Enter a valid non-negative number of MiB.</FieldError>
                            ) : (
                                <FieldDescription className="font-mono t-tabular">
                                    Target cap: {formatBytes(resolvedOverrideBytes ?? 0)} (configured max:{' '}
                                    {formatBytes(maxBytes)})
                                </FieldDescription>
                            )}
                        </Field>
                    ) : null}

                    <dl className="grid grid-cols-2 gap-2 rounded-control border border-border-subtle bg-surface px-3 py-2 text-[11.5px] leading-4">
                        <div className="min-w-0">
                            <dt className="text-ink-faint">Current committed</dt>
                            <dd className="mt-0.5 font-mono font-semibold text-ink t-tabular">
                                {formatBytes(totalBytes)}
                            </dd>
                        </div>
                        <div className="min-w-0">
                            <dt className="text-ink-faint">Target after prune</dt>
                            <dd
                                className="mt-0.5 truncate font-mono font-semibold text-ink t-tabular"
                                title={previewTargetText}
                            >
                                {previewTargetText}
                            </dd>
                        </div>
                    </dl>
                </div>

                <div className="mt-5 flex items-center justify-end gap-2">
                    <AlertDialogClose value="cancel" disabled={submitting}>
                        Cancel
                    </AlertDialogClose>
                    <AlertDialogClose
                        value="confirm"
                        tone="danger"
                        disabled={submitting || isCustomInvalid}
                        onClick={() => void handlePrune()}
                    >
                        {submitting ? 'Pruning…' : 'Prune cache'}
                    </AlertDialogClose>
                </div>
            </AlertDialogContent>
        </AlertDialog>
    );
}
