export function cn(...values: Array<string | false | null | undefined>): string {
    let result = '';
    for (const value of values) {
        if (!value) {
            continue;
        }
        result = result ? `${result} ${value}` : value;
    }
    return result;
}

export function mergePartClassName<S>(
    base: string,
    className?: string | ((state: S) => string | undefined),
): string | ((state: S) => string) {
    if (typeof className === 'function') {
        return (state: S) => cn(base, className(state));
    }
    return cn(base, className);
}
