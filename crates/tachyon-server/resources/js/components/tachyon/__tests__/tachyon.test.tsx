import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vite-plus/test';

import { BrandMark, LogSourceTag, MonoChip, resolveStatusMeta, StatusBadge } from '@/components/tachyon';
import type {
    GithubAppConfiguredVia,
    JobConclusion,
    JobEventLevel,
    JobStatus,
    LogSource,
    NodeStatus,
    RunStatus,
    SemanticTone,
    StepLogStatus,
} from '@/types';

describe('BrandMark', () => {
    it('renders the official Tachyon emblem at 24x24px by default', () => {
        render(<BrandMark />);
        const svg = screen.getByRole('img', { name: 'Tachyon' });
        expect(svg.getAttribute('width')).toBe('24');
        expect(svg.getAttribute('height')).toBe('24');
        expect(svg.getAttribute('viewBox')).toBe('0 0 128 128');
        expect(svg.querySelector('rect')?.getAttribute('fill')).toBe('#050505');
        expect(svg.querySelectorAll('path[fill="#FFFFFF"]')).toHaveLength(2);
        expect(svg.querySelector('path[fill="#10B981"]')).not.toBeNull();
    });

    it('supports custom size and decorative mode', () => {
        const { container } = render(<BrandMark size={32} decorative />);
        const svg = container.querySelector('svg');
        expect(svg?.getAttribute('width')).toBe('32');
        expect(svg?.getAttribute('height')).toBe('32');
        expect(svg?.getAttribute('aria-hidden')).toBe('true');
        expect(svg?.getAttribute('role')).toBeNull();
    });
});

describe('StatusBadge', () => {
    const runAndJobCases: Array<{
        status: RunStatus | JobStatus;
        tone: SemanticTone;
        glyph: string;
        spin?: boolean;
    }> = [
        { status: 'queued', tone: 'muted', glyph: 'dashed-dot' },
        { status: 'in_progress', tone: 'warn', glyph: 'spinner', spin: true },
        { status: 'completed', tone: 'ok', glyph: 'check-circle' },
        { status: 'cancelled', tone: 'muted', glyph: 'slash-circle' },
        { status: 'failed', tone: 'err', glyph: 'x-circle' },
    ];

    it.each(runAndJobCases)(
        'renders RunStatus/JobStatus "$status" with tone "$tone" and glyph "$glyph"',
        ({ status, tone, glyph, spin }) => {
            const { container } = render(<StatusBadge status={status} />);
            const badge = container.querySelector('[data-status]');
            expect(badge?.getAttribute('data-status')).toBe(status);
            expect(badge?.getAttribute('data-tone')).toBe(tone);

            const svg = badge?.querySelector('svg');
            expect(svg?.getAttribute('data-glyph')).toBe(glyph);
            if (spin) {
                expect(svg?.classList.contains('t-spin')).toBe(true);
            } else {
                expect(svg?.classList.contains('t-spin')).toBe(false);
            }
        },
    );

    const conclusionCases: Array<{
        conclusion: JobConclusion;
        tone: SemanticTone;
        label: string;
        glyph: string;
    }> = [
        { conclusion: 'success', tone: 'ok', label: 'Success', glyph: 'check-circle' },
        { conclusion: 'failure', tone: 'err', label: 'Failure', glyph: 'x-circle' },
        { conclusion: 'cancelled', tone: 'muted', label: 'Cancelled', glyph: 'slash-circle' },
        { conclusion: 'timed_out', tone: 'err', label: 'Timed Out', glyph: 'clock-circle' },
        { conclusion: 'skipped', tone: 'muted', label: 'Skipped', glyph: 'minus-circle' },
        { conclusion: 'neutral', tone: 'muted', label: 'Neutral', glyph: 'minus-circle' },
        { conclusion: 'action_required', tone: 'warn', label: 'Action Req', glyph: 'alert-triangle' },
        { conclusion: 'stale', tone: 'muted', label: 'Stale', glyph: 'pause-circle' },
    ];

    it.each(conclusionCases)(
        'delegates completed runs/jobs to JobConclusion "$conclusion"',
        ({ conclusion, tone, label, glyph }) => {
            const { container } = render(<StatusBadge status="completed" conclusion={conclusion} />);
            const badge = container.querySelector('[data-status]');
            expect(badge?.getAttribute('data-status')).toBe(conclusion);
            expect(badge?.getAttribute('data-tone')).toBe(tone);
            expect(badge?.textContent).toBe(label);
            expect(badge?.querySelector('svg')?.getAttribute('data-glyph')).toBe(glyph);
        },
    );

    const nodeCases: Array<{ status: NodeStatus; tone: SemanticTone; glyph: string; hatch?: boolean }> = [
        { status: 'online', tone: 'ok', glyph: 'check-circle' },
        { status: 'draining', tone: 'drain', glyph: 'pause-circle', hatch: true },
        { status: 'offline', tone: 'err', glyph: 'x-circle' },
    ];

    it.each(nodeCases)('renders NodeStatus "$status" with non-color signifiers', ({ status, tone, glyph, hatch }) => {
        const { container } = render(<StatusBadge status={status} />);
        const badge = container.querySelector('[data-status]');
        expect(badge?.getAttribute('data-status')).toBe(status);
        expect(badge?.getAttribute('data-tone')).toBe(tone);
        expect(badge?.querySelector('svg')?.getAttribute('data-glyph')).toBe(glyph);
        expect(badge?.classList.contains('t-hatch-draining')).toBe(Boolean(hatch));
    });

    const stepCases: Array<{ status: StepLogStatus; tone: SemanticTone; glyph: string }> = [
        { status: 'completed', tone: 'ok', glyph: 'check-circle' },
        { status: 'in_progress', tone: 'warn', glyph: 'spinner' },
        { status: 'failed', tone: 'err', glyph: 'x-circle' },
    ];

    it.each(stepCases)('renders StepLogStatus "$status"', ({ status, tone, glyph }) => {
        const meta = resolveStatusMeta(status);
        expect(meta.tone).toBe(tone);
        expect(meta.glyph).toBe(glyph);
    });

    const eventLevelCases: Array<{ level: JobEventLevel; tone: SemanticTone; glyph: string }> = [
        { level: 'debug', tone: 'muted', glyph: 'debug-dot' },
        { level: 'info', tone: 'info', glyph: 'info-circle' },
        { level: 'warn', tone: 'warn', glyph: 'alert-triangle' },
        { level: 'error', tone: 'err', glyph: 'x-circle' },
    ];

    it.each(eventLevelCases)('renders JobEventLevel "$level"', ({ level, tone, glyph }) => {
        const { container } = render(<StatusBadge status={level} />);
        const badge = container.querySelector('[data-status]');
        expect(badge?.getAttribute('data-status')).toBe(level);
        expect(badge?.getAttribute('data-tone')).toBe(tone);
        expect(badge?.querySelector('svg')?.getAttribute('data-glyph')).toBe(glyph);
    });

    const configuredViaCases: Array<{ via: GithubAppConfiguredVia; tone: SemanticTone; glyph: string }> = [
        { via: 'manifest', tone: 'ok', glyph: 'check-circle' },
        { via: 'manual', tone: 'muted', glyph: 'sliders' },
    ];

    it.each(configuredViaCases)('renders GithubAppConfiguredVia "$via" as mono status chip', ({ via, tone, glyph }) => {
        const { container } = render(<StatusBadge status={via} />);
        const badge = container.querySelector('[data-status]');
        expect(badge?.getAttribute('data-status')).toBe(via);
        expect(badge?.getAttribute('data-tone')).toBe(tone);
        expect(badge?.textContent).toBe(via);
        expect(badge?.classList.contains('font-mono')).toBe(true);
        expect(badge?.querySelector('svg')?.getAttribute('data-glyph')).toBe(glyph);
    });

    it('provides an accessible aria-label in iconOnly mode', () => {
        render(<StatusBadge status="timed_out" iconOnly />);
        const badge = screen.getByRole('img', { name: 'Timed Out' });
        expect(badge.getAttribute('data-status')).toBe('timed_out');
        expect(badge.textContent).toBe('');
    });
});

describe('LogSourceTag', () => {
    const cases: Array<{ source: LogSource; code: string }> = [
        { source: 'wiretap', code: 'TAP' },
        { source: 'container_stdout', code: 'OUT' },
        { source: 'container_stderr', code: 'ERR' },
        { source: 'system', code: 'SYS' },
    ];

    it.each(cases)('renders "$source" as 3-char mono tag "$code"', ({ source, code }) => {
        const { container } = render(<LogSourceTag source={source} />);
        const tag = container.querySelector('[data-log-source]');
        expect(tag?.getAttribute('data-log-source')).toBe(source);
        expect(tag?.getAttribute('data-tag')).toBe(code);
        expect(tag?.textContent).toBe(code);
        expect(tag?.classList.contains('font-mono')).toBe(true);
        expect(tag?.classList.contains('t-tabular')).toBe(true);
    });
});

describe('MonoChip', () => {
    it('truncates long branch/SHA values with tabular numerals and a native title tooltip', () => {
        const longBranch = 'feat/very-long-branch-name-exceeding-eighty-characters-for-tachyon-ci-verification-suite';
        render(<MonoChip>{longBranch}</MonoChip>);
        const chip = screen.getByTitle(longBranch);
        expect(chip.textContent).toBe(longBranch);
        expect(chip.classList.contains('font-mono')).toBe(true);
        expect(chip.classList.contains('t-tabular')).toBe(true);
        expect(chip.classList.contains('min-w-0')).toBe(true);
        expect(chip.classList.contains('truncate')).toBe(true);
    });
});
