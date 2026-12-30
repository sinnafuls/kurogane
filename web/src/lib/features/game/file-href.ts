import { cleanPath, parentOf } from '#lib/features/files/paths.js';

/** The files page with one file open. `page` is that page's address. */
export function fileHref(page: string, path: string): string {
	const file = cleanPath(path);
	return `${page}?${new URLSearchParams({ path: parentOf(file), file })}`;
}
