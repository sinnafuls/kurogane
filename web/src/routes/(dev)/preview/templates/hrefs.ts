import { resolve } from '$app/paths';
import type { TemplateHrefs } from '#lib/features/templates/api.js';

const editor = () => resolve('/(dev)/preview/templates/edit');

/** Where the template pages are in the preview. */
export const previewHrefs: TemplateHrefs = {
	list: resolve('/(dev)/preview/templates'),
	edit: (id) => `${editor()}?id=${encodeURIComponent(id)}`,
	copy: (id) => `${editor()}?from=${encodeURIComponent(id)}`
};
