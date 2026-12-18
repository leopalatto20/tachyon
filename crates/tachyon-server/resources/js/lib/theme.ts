import { useCallback, useSyncExternalStore } from 'react';

export type Theme = 'dark' | 'light';

export const THEME_STORAGE_KEY = 'tachyon-theme';
export const DEFAULT_THEME: Theme = 'dark';

const listeners = new Set<() => void>();

export function isTheme(value: unknown): value is Theme {
    return value === 'dark' || value === 'light';
}

export function readStoredTheme(): Theme | null {
    if (typeof window === 'undefined') {
        return null;
    }

    try {
        const stored = window.localStorage.getItem(THEME_STORAGE_KEY);
        return isTheme(stored) ? stored : null;
    } catch {
        return null;
    }
}

export function getResolvedTheme(): Theme {
    if (typeof document !== 'undefined') {
        const current = document.documentElement.dataset.theme;
        if (isTheme(current)) {
            return current;
        }
    }

    return readStoredTheme() ?? DEFAULT_THEME;
}

function notifyListeners(): void {
    for (const listener of listeners) {
        listener();
    }
}

export function applyTheme(theme: Theme, options?: { persist?: boolean }): Theme {
    if (typeof document !== 'undefined') {
        document.documentElement.dataset.theme = theme;
        document.documentElement.style.colorScheme = theme;
    }

    if (options?.persist !== false && typeof window !== 'undefined') {
        try {
            window.localStorage.setItem(THEME_STORAGE_KEY, theme);
        } catch {
            // Storage may be unavailable in private browsing or restricted contexts.
        }
    }

    notifyListeners();
    return theme;
}

export function toggleTheme(): Theme {
    return applyTheme(getResolvedTheme() === 'dark' ? 'light' : 'dark');
}

export function subscribeTheme(listener: () => void): () => void {
    listeners.add(listener);

    if (typeof window === 'undefined') {
        return () => {
            listeners.delete(listener);
        };
    }

    const handleStorage = (event: StorageEvent) => {
        if (event.key !== THEME_STORAGE_KEY) {
            return;
        }

        const nextTheme = isTheme(event.newValue) ? event.newValue : DEFAULT_THEME;
        if (typeof document !== 'undefined') {
            document.documentElement.dataset.theme = nextTheme;
            document.documentElement.style.colorScheme = nextTheme;
        }
        listener();
    };

    window.addEventListener('storage', handleStorage);

    return () => {
        listeners.delete(listener);
        window.removeEventListener('storage', handleStorage);
    };
}

export function useTheme(): {
    theme: Theme;
    setTheme: (theme: Theme) => void;
    toggleTheme: () => void;
} {
    const theme = useSyncExternalStore(subscribeTheme, getResolvedTheme, () => DEFAULT_THEME);
    const setTheme = useCallback((next: Theme) => {
        applyTheme(next);
    }, []);
    const toggle = useCallback(() => {
        toggleTheme();
    }, []);

    return { theme, setTheme, toggleTheme: toggle };
}
