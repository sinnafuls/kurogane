import { error } from '@sveltejs/kit';
import { undrawn } from '#lib/features/undrawn.js';
import type { PageLoad } from './$types';

export const load: PageLoad = () => {
	if (!undrawn) error(404, 'Not found');
};
