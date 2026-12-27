import { dev } from '$app/env';
import { error } from '@sveltejs/kit';

// Design pages use sample data, so they exist only under `vite dev`. Pages in this group
// must also load their content with `if (dev) await import(...)`, which removes the sample
// data itself from production builds.
export function load() {
	if (!dev) error(404, 'Not found');
}
