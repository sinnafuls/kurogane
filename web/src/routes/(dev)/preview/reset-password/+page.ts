import type { Component } from 'svelte';
import type { PageLoad } from './$types';

// The condition sits on the import itself, so a production build drops the whole page
// and its sample data instead of leaving an unreferenced chunk behind.
export const load: PageLoad = async () => {
	let content: Component | undefined;
	if (import.meta.env.DEV) content = (await import('./reset-password-preview.svelte')).default;
	return { content };
};
