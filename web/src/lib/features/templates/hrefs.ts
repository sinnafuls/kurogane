import { resolve } from '$app/paths';
import type { TemplateHrefs } from './api.js';

/** Where the template pages are in the app. */
export const templateHrefs: TemplateHrefs = {
	list: resolve('/(app)/admin/templates'),
	edit: (id) => resolve('/(app)/admin/templates/[id]', { id }),
	copy: (id) => `${resolve('/(app)/admin/templates/new')}?from=${encodeURIComponent(id)}`
};
