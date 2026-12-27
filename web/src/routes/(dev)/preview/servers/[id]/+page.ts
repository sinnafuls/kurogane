import { error } from '@sveltejs/kit';
import type { PageLoad } from './$types';

// Each condition sits on its import, so a production build drops the page and its sample
// data instead of leaving unreferenced chunks behind. The ids that exist are sample data
// too, which is why the folder is [id] and not a name.
export const load: PageLoad = async ({ params }) => {
	let sample: typeof import('./sample.js') | undefined;
	if (import.meta.env.DEV) sample = await import('./sample.js');
	if (!sample?.find(params.id)) error(404, 'Not found');

	let content: typeof import('./console-preview.svelte').default | undefined;
	if (import.meta.env.DEV) content = (await import('./console-preview.svelte')).default;
	return { content, id: params.id };
};
