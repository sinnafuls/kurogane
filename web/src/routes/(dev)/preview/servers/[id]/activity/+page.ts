import { error } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ params }) => {
	let sample: typeof import('../sample.js') | undefined;
	if (import.meta.env.DEV) sample = await import('../sample.js');
	if (!sample?.find(params.id)) error(404, 'Not found');

	let content: typeof import('./activity-preview.svelte').default | undefined;
	if (import.meta.env.DEV) content = (await import('./activity-preview.svelte')).default;
	return { content, id: params.id };
};
