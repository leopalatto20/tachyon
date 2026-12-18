import '../css/app.css';
import { createInertiaApp, router } from '@inertiajs/react';

import AppShell from './layouts/AppShell';

void createInertiaApp({
    serverHead: true,
    layout: (name) => (name === 'Error' ? undefined : AppShell),
    progress: {
        color: '#10b981',
    },
});

if (import.meta.env.DEV && typeof document !== 'undefined') {
    document.addEventListener('laravel:restarted', (event) => {
        event.preventDefault();
        router.reload();
    });
}
