import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vite-plus/test';

import { isEditableTarget, useGlobalShortcuts, useRovingFocus } from '@/lib/keyboard';

function ShortcutHarness({
    onPalette,
    onSearch,
    onEscape,
}: {
    onPalette: () => void;
    onSearch: () => void;
    onEscape: () => void;
}) {
    useGlobalShortcuts([
        { key: 'k', mod: true, allowInEditable: true, handler: onPalette },
        { key: '/', handler: onSearch },
        { key: 'Escape', allowInEditable: true, handler: onEscape },
    ]);

    return (
        <div>
            <button type="button">Toolbar action</button>
            <input aria-label="Search filter" />
            <textarea aria-label="Notes" />
            <select aria-label="Status">
                <option value="all">All</option>
            </select>
            <div contentEditable suppressContentEditableWarning aria-label="Rich editor">
                Editable
            </div>
        </div>
    );
}

function RovingListHarness({
    items,
    loop = false,
    onActivate,
}: {
    items: Array<{ id: string; label: string; disabled?: boolean }>;
    loop?: boolean;
    onActivate?: (id: string) => void;
}) {
    const { getItemProps } = useRovingFocus({
        orientation: 'vertical',
        loop,
        onActivate,
    });

    return (
        <div>
            {items.map((item) => {
                const props = getItemProps(item.id, { disabled: item.disabled });
                return (
                    <div
                        key={item.id}
                        ref={props.ref}
                        tabIndex={props.tabIndex}
                        onKeyDown={props.onKeyDown}
                        onFocus={props.onFocus}
                        data-roving-focused={props['data-roving-focused']}
                        data-testid={`row-${item.id}`}
                    >
                        {item.label}
                    </div>
                );
            })}
        </div>
    );
}

describe('keyboard shortcuts & editable target suppression', () => {
    it('detects input, textarea, select, and contentEditable targets', () => {
        render(
            <div>
                <button type="button">Btn</button>
                <input aria-label="Text" />
                <textarea aria-label="Area" />
                <select aria-label="Sel" />
                <div contentEditable suppressContentEditableWarning data-testid="ce">
                    <span>Nested</span>
                </div>
            </div>,
        );

        expect(isEditableTarget(screen.getByRole('button', { name: 'Btn' }))).toBe(false);
        expect(isEditableTarget(screen.getByLabelText('Text'))).toBe(true);
        expect(isEditableTarget(screen.getByLabelText('Area'))).toBe(true);
        expect(isEditableTarget(screen.getByLabelText('Sel'))).toBe(true);
        expect(isEditableTarget(screen.getByTestId('ce'))).toBe(true);
        expect(isEditableTarget(screen.getByText('Nested'))).toBe(true);
    });

    it('suppresses plain shortcuts inside editable elements while allowing mod+k and Escape', () => {
        const onPalette = vi.fn();
        const onSearch = vi.fn();
        const onEscape = vi.fn();

        render(<ShortcutHarness onPalette={onPalette} onSearch={onSearch} onEscape={onEscape} />);

        const input = screen.getByLabelText('Search filter');
        const textarea = screen.getByLabelText('Notes');
        const select = screen.getByLabelText('Status');
        const button = screen.getByRole('button', { name: 'Toolbar action' });

        fireEvent.keyDown(input, { key: '/' });
        fireEvent.keyDown(textarea, { key: '/' });
        fireEvent.keyDown(select, { key: '/' });
        expect(onSearch).not.toHaveBeenCalled();

        fireEvent.keyDown(button, { key: '/' });
        expect(onSearch).toHaveBeenCalledTimes(1);

        fireEvent.keyDown(input, { key: 'k', metaKey: true });
        fireEvent.keyDown(input, { key: 'k', ctrlKey: true });
        expect(onPalette).toHaveBeenCalledTimes(2);

        fireEvent.keyDown(input, { key: 'Escape' });
        expect(onEscape).toHaveBeenCalledTimes(1);
    });
});

describe('useRovingFocus', () => {
    const rows = [
        { id: 'run-1', label: 'Run #101' },
        { id: 'run-2', label: 'Run #102' },
        { id: 'run-3', label: 'Run #103' },
    ];

    it('maintains a single tab stop and navigates with j/k, ArrowDown/ArrowUp, Home/End, and Enter', async () => {
        const user = userEvent.setup();
        const onActivate = vi.fn();
        render(<RovingListHarness items={rows} onActivate={onActivate} />);

        const row1 = screen.getByTestId('row-run-1');
        const row2 = screen.getByTestId('row-run-2');
        const row3 = screen.getByTestId('row-run-3');

        expect(row1.tabIndex).toBe(0);
        expect(row2.tabIndex).toBe(-1);
        expect(row3.tabIndex).toBe(-1);

        row1.focus();
        expect(document.activeElement).toBe(row1);

        await user.keyboard('j');
        expect(document.activeElement).toBe(row2);
        expect(row1.tabIndex).toBe(-1);
        expect(row2.tabIndex).toBe(0);
        expect(row3.tabIndex).toBe(-1);

        await user.keyboard('{ArrowDown}');
        expect(document.activeElement).toBe(row3);
        expect(row3.tabIndex).toBe(0);

        await user.keyboard('k');
        expect(document.activeElement).toBe(row2);

        await user.keyboard('{Home}');
        expect(document.activeElement).toBe(row1);

        await user.keyboard('{End}');
        expect(document.activeElement).toBe(row3);

        await user.keyboard('{ArrowUp}');
        expect(document.activeElement).toBe(row2);

        await user.keyboard('{Enter}');
        expect(onActivate).toHaveBeenCalledWith('run-2');
    });
});
