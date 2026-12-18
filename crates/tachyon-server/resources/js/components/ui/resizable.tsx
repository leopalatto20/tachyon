import {
    createResizableController,
    Resizable as BaseResizable,
    ResizableHandle as BaseResizableHandle,
    ResizablePanel as BaseResizablePanel,
    resizableStorageKey,
} from '@ui-sdk/react/resizable';
import type { ComponentProps } from 'react';

import { mergePartClassName } from '@/lib/cn';

export { createResizableController, resizableStorageKey };

export function Resizable({ className, ...props }: ComponentProps<typeof BaseResizable>) {
    return (
        <BaseResizable
            {...props}
            className={mergePartClassName(
                'flex h-full w-full min-h-0 min-w-0 data-[orientation=vertical]:flex-col',
                className,
            )}
        />
    );
}

export function ResizablePanel({ className, ...props }: ComponentProps<typeof BaseResizablePanel>) {
    return (
        <BaseResizablePanel
            {...props}
            className={mergePartClassName('h-full min-h-0 min-w-0 overflow-hidden', className)}
        />
    );
}

export function ResizableHandle({ className, ...props }: ComponentProps<typeof BaseResizableHandle>) {
    return (
        <BaseResizableHandle
            {...props}
            className={mergePartClassName(
                'group relative flex shrink-0 touch-none items-center justify-center select-none data-[orientation=horizontal]:h-full data-[orientation=horizontal]:w-[7px] data-[orientation=horizontal]:cursor-col-resize data-[orientation=vertical]:h-[7px] data-[orientation=vertical]:w-full data-[orientation=vertical]:cursor-row-resize before:block before:bg-border before:transition-all before:duration-120 before:content-[""] data-[orientation=horizontal]:before:h-full data-[orientation=horizontal]:before:w-px data-[orientation=vertical]:before:h-px data-[orientation=vertical]:before:w-full hover:before:bg-accent focus-visible:before:bg-accent data-dragging:before:bg-accent data-[orientation=horizontal]:hover:before:w-[2px] data-[orientation=horizontal]:focus-visible:before:w-[2px] data-[orientation=horizontal]:data-dragging:before:w-[2px] data-[orientation=vertical]:hover:before:h-[2px] data-[orientation=vertical]:focus-visible:before:h-[2px] data-[orientation=vertical]:data-dragging:before:h-[2px]',
                className,
            )}
        />
    );
}
