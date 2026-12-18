import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, resolve } from 'node:path';

import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, expect, it, vi } from 'vite-plus/test';

import {
    AlertDialog,
    AlertDialogBackdrop,
    AlertDialogClose,
    AlertDialogContent,
    AlertDialogDescription,
    AlertDialogTitle,
    AlertDialogTrigger,
    Dialog,
    DialogBackdrop,
    DialogClose,
    DialogContent,
    DialogDescription,
    DialogTitle,
    DialogTrigger,
    Drawer,
    DrawerBackdrop,
    DrawerClose,
    DrawerContent,
    DrawerTitle,
    DrawerTrigger,
    Field,
    FieldError,
    FieldLabel,
    getUtilizationTone,
    Input,
    Menu,
    MenuContent,
    MenuItem,
    MenuTrigger,
    Meter,
    MeterIndicator,
    MeterLabel,
    MeterTrack,
    MeterValue,
    NumberInput,
    NumberInputControl,
    NumberInputDecrement,
    NumberInputGroup,
    NumberInputIncrement,
    OverlayHost,
    Popover,
    PopoverClose,
    PopoverContent,
    PopoverTitle,
    PopoverTrigger,
    Resizable,
    ResizableHandle,
    ResizablePanel,
    SegmentedControl,
    SegmentedControlIndicator,
    SegmentedControlItem,
    Select,
    SelectContent,
    SelectItem,
    SelectTrigger,
    SelectValue,
    Switch,
    SwitchThumb,
    Tabs,
    TabsList,
    TabsPanel,
    TabsTab,
    toast,
    Toggle,
} from '@/components/ui';

describe('Meter utilization thresholds', () => {
    it.each([
        [0, 'ok'],
        [42.5, 'ok'],
        [69.9, 'ok'],
        [70, 'warn'],
        [84.9, 'warn'],
        [85, 'err'],
        [99.4, 'err'],
        [100, 'err'],
    ] as const)('maps %f% to tone "%s"', (value, expectedTone) => {
        expect(getUtilizationTone(value)).toBe(expectedTone);

        const { container } = render(
            <Meter value={value} aria-label="CPU utilization">
                <MeterLabel>CPU</MeterLabel>
                <MeterValue />
                <MeterTrack>
                    <MeterIndicator />
                </MeterTrack>
            </Meter>,
        );

        const meter = screen.getByRole('meter', { name: 'CPU utilization' });
        expect(meter.getAttribute('data-tone')).toBe(expectedTone);
        expect(container.querySelector('[data-slot="meter-value"]')?.getAttribute('data-tone')).toBe(expectedTone);
        expect(container.querySelector('[data-slot="meter-indicator"]')?.getAttribute('data-tone')).toBe(expectedTone);
    });
});

describe('Overlay keyboard focus & Esc recovery', () => {
    it('Dialog opens, moves focus inside, and restores focus to trigger on Esc', async () => {
        const user = userEvent.setup();
        render(
            <Dialog>
                <DialogTrigger>Open settings</DialogTrigger>
                <DialogBackdrop />
                <DialogContent>
                    <DialogTitle>Settings</DialogTitle>
                    <DialogDescription>Configure runner options.</DialogDescription>
                    <DialogClose>Close</DialogClose>
                </DialogContent>
            </Dialog>,
        );

        const trigger = screen.getByRole('button', { name: 'Open settings' });
        await user.click(trigger);

        expect(await screen.findByRole('dialog', { name: 'Settings' })).toBeTruthy();

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByRole('dialog', { name: 'Settings' })).toBeNull();
        });
        expect(document.activeElement).toBe(trigger);
    });

    it('AlertDialog runs confirm action and restores focus on Esc', async () => {
        const user = userEvent.setup();
        const onConfirm = vi.fn();

        render(
            <AlertDialog>
                <AlertDialogTrigger>Cancel job</AlertDialogTrigger>
                <AlertDialogBackdrop />
                <AlertDialogContent>
                    <AlertDialogTitle>Cancel running job?</AlertDialogTitle>
                    <AlertDialogDescription>The container will receive SIGTERM.</AlertDialogDescription>
                    <AlertDialogClose>Keep running</AlertDialogClose>
                    <AlertDialogClose value="confirm" action={onConfirm}>
                        Confirm cancel
                    </AlertDialogClose>
                </AlertDialogContent>
            </AlertDialog>,
        );

        const trigger = screen.getByRole('button', { name: 'Cancel job' });
        await user.click(trigger);
        expect(await screen.findByRole('alertdialog', { name: 'Cancel running job?' })).toBeTruthy();

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByRole('alertdialog')).toBeNull();
        });
        expect(document.activeElement).toBe(trigger);
        expect(onConfirm).not.toHaveBeenCalled();

        await user.click(trigger);
        await user.click(await screen.findByRole('button', { name: 'Confirm cancel' }));
        expect(onConfirm).toHaveBeenCalledTimes(1);
    });

    it('Drawer opens from right edge and restores focus on Esc', async () => {
        const user = userEvent.setup();
        render(
            <Drawer side="right">
                <DrawerTrigger>Inspect logs</DrawerTrigger>
                <DrawerBackdrop />
                <DrawerContent>
                    <DrawerTitle>Log Inspector</DrawerTitle>
                    <DrawerClose>Close drawer</DrawerClose>
                </DrawerContent>
            </Drawer>,
        );

        const trigger = screen.getByRole('button', { name: 'Inspect logs' });
        await user.click(trigger);

        const dialog = await screen.findByRole('dialog', { name: 'Log Inspector' });
        expect(dialog.getAttribute('data-side')).toBe('right');

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByRole('dialog', { name: 'Log Inspector' })).toBeNull();
        });
        expect(document.activeElement).toBe(trigger);
    });

    it('Popover opens and restores focus on Esc', async () => {
        const user = userEvent.setup();
        render(
            <Popover>
                <PopoverTrigger>Re-run options</PopoverTrigger>
                <PopoverContent>
                    <PopoverTitle>Re-run workflow</PopoverTitle>
                    <PopoverClose>Done</PopoverClose>
                </PopoverContent>
            </Popover>,
        );

        const trigger = screen.getByRole('button', { name: 'Re-run options' });
        await user.click(trigger);
        expect(await screen.findByText('Re-run workflow')).toBeTruthy();

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByText('Re-run workflow')).toBeNull();
        });
        expect(document.activeElement).toBe(trigger);
    });

    it('Menu supports keyboard selection and Esc focus recovery', async () => {
        const user = userEvent.setup();
        const onRerunFailed = vi.fn();
        render(
            <Menu>
                <MenuTrigger>Run actions</MenuTrigger>
                <MenuContent>
                    <MenuItem value="failed" onSelect={onRerunFailed}>
                        Re-run failed jobs
                    </MenuItem>
                    <MenuItem value="all">Re-run all jobs</MenuItem>
                </MenuContent>
            </Menu>,
        );

        const trigger = screen.getByRole('button', { name: 'Run actions' });
        await user.click(trigger);
        expect(await screen.findByRole('menu')).toBeTruthy();

        await user.keyboard('{Escape}');
        await waitFor(() => {
            expect(screen.queryByRole('menu')).toBeNull();
        });
        expect(document.activeElement).toBe(trigger);

        await user.click(trigger);
        await user.click(await screen.findByRole('menuitem', { name: 'Re-run failed jobs' }));
        expect(onRerunFailed).toHaveBeenCalledTimes(1);
    });
});

describe('Layout, form & telemetry controls', () => {
    it('wires Switch, Toggle, Tabs, SegmentedControl, Resizable, Field, Input, NumberInput, Select, and OverlayHost', async () => {
        const user = userEvent.setup();
        render(
            <div>
                <OverlayHost />
                <Field invalid>
                    <FieldLabel>Repository labels</FieldLabel>
                    <Input defaultValue="self-hosted,linux" />
                    <FieldError>Labels are required</FieldError>
                </Field>

                <Field>
                    <FieldLabel>Max concurrency</FieldLabel>
                    <NumberInput defaultValue={4} min={1} max={16}>
                        <NumberInputGroup>
                            <NumberInputDecrement aria-label="Decrease concurrency">-</NumberInputDecrement>
                            <NumberInputControl />
                            <NumberInputIncrement aria-label="Increase concurrency">+</NumberInputIncrement>
                        </NumberInputGroup>
                    </NumberInput>
                </Field>

                <Field>
                    <FieldLabel>Status filter</FieldLabel>
                    <Select defaultValue="all">
                        <SelectTrigger>
                            <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                            <SelectItem value="all">All runs</SelectItem>
                            <SelectItem value="failed">Failed</SelectItem>
                        </SelectContent>
                    </Select>
                </Field>

                <Switch aria-label="Enable Docker">
                    <SwitchThumb />
                </Switch>

                <Toggle aria-label="Tail lock">Tail</Toggle>

                <SegmentedControl aria-label="View mode" defaultValue="live">
                    <SegmentedControlIndicator />
                    <SegmentedControlItem value="live">Live</SegmentedControlItem>
                    <SegmentedControlItem value="history">History</SegmentedControlItem>
                </SegmentedControl>

                <Tabs defaultValue="logs">
                    <TabsList aria-label="Inspector views">
                        <TabsTab value="logs">Logs</TabsTab>
                        <TabsTab value="steps">Steps</TabsTab>
                    </TabsList>
                    <TabsPanel value="logs">Log output</TabsPanel>
                    <TabsPanel value="steps">Step summary</TabsPanel>
                </Tabs>

                <Resizable>
                    <ResizablePanel defaultSize={44} minSize={28}>
                        Run board
                    </ResizablePanel>
                    <ResizableHandle aria-label="Resize run board and log inspector" />
                    <ResizablePanel defaultSize={56} minSize={28}>
                        Log inspector
                    </ResizablePanel>
                </Resizable>
            </div>,
        );

        expect(screen.getByRole('textbox', { name: 'Repository labels' })).toBeTruthy();
        expect(screen.getByText('Labels are required')).toBeTruthy();
        const concurrencyInput = screen.getByRole('textbox', { name: 'Max concurrency' }) as HTMLInputElement;
        expect(concurrencyInput.value).toBe('4');
        await user.click(screen.getByRole('button', { name: 'Increase concurrency' }));
        expect(concurrencyInput.value).toBe('5');
        expect(screen.getByRole('combobox', { name: 'Status filter' })).toBeTruthy();
        expect(screen.getByRole('separator', { name: 'Resize run board and log inspector' })).toBeTruthy();

        const dockerSwitch = screen.getByRole('switch', { name: 'Enable Docker' });
        expect(dockerSwitch.hasAttribute('data-checked')).toBe(false);
        dockerSwitch.focus();
        await user.keyboard(' ');
        expect(dockerSwitch.hasAttribute('data-checked')).toBe(true);

        const tailToggle = screen.getByRole('button', { name: 'Tail lock' });
        expect(tailToggle.hasAttribute('data-pressed')).toBe(false);
        tailToggle.focus();
        await user.keyboard(' ');
        expect(tailToggle.hasAttribute('data-pressed')).toBe(true);

        const historyOption = screen.getByRole('radio', { name: 'History' });
        await user.click(historyOption);
        expect(historyOption.getAttribute('aria-checked')).toBe('true');

        await user.click(screen.getByRole('tab', { name: 'Steps' }));
        expect(screen.getByText('Step summary')).toBeTruthy();

        toast.success('Node drained');
        expect(await screen.findByText('Node drained')).toBeTruthy();
        toast.dismiss();
    });
});

function collectSourceFiles(dir: string): string[] {
    const files: string[] = [];
    for (const entry of readdirSync(dir)) {
        if (entry === '__tests__') {
            continue;
        }
        const full = join(dir, entry);
        if (statSync(full).isDirectory()) {
            files.push(...collectSourceFiles(full));
        } else if (full.endsWith('.ts') || full.endsWith('.tsx')) {
            files.push(full);
        }
    }
    return files;
}

describe('DESIGN.md §4 & §6 architectural fitness checks', () => {
    const componentsRoot = resolve(process.cwd(), 'resources/js/components');
    const sourceFiles = collectSourceFiles(componentsRoot);

    it('imports @ui-sdk/react strictly from component entry points and never from internal paths', () => {
        expect(sourceFiles.length).toBeGreaterThan(0);

        for (const file of sourceFiles) {
            const content = readFileSync(file, 'utf8');
            expect(content, `${file} must not barrel-import @ui-sdk/react`).not.toMatch(
                /from\s+['"]@ui-sdk\/react['"]/,
            );
            expect(content, `${file} must not import @ui-sdk/core/internal/*`).not.toMatch(/@ui-sdk\/core\/internal/);
            expect(content, `${file} must not use legacy as= prop`).not.toMatch(/\bas=\{/);
            expect(content, `${file} must not hand-roll ARIA widget roles`).not.toMatch(
                /role=["'](dialog|alertdialog|listbox|tablist|separator|switch|menu)["']/,
            );
            expect(content, `${file} must not use Tailwind default blue/indigo accents`).not.toMatch(
                /\b(blue|indigo)-(400|500|600)\b/,
            );
        }
    });
});
