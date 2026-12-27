import { error } from '@sveltejs/kit';

// Design and preview pages use sample data, so they exist only under `vite dev`.
//
// Pages in this group must load their content, sample data included, with
// `if (import.meta.env.DEV) await import(...)`, the condition written inline at each import.
// Vite replaces `import.meta.env.DEV` with `false` before it follows imports, so a production
// build never sees the file. `dev` from `$app/env` is not enough: it is an ordinary variable
// to the bundler, which still writes the sample chunk into the build.
export function load() {
	if (!import.meta.env.DEV) error(404, 'Not found');
}
