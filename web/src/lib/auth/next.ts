const SIGN_IN = '/sign-in';

/**
 * Where to go after signing in. Only a path on this site is accepted; anything that a
 * browser could read as another site (`//host`, `/\host`, a full URL) becomes `/`.
 */
export function safeNext(value: string | null | undefined, origin: string): string {
	if (!value || !value.startsWith('/') || value.startsWith('//')) return '/';
	// Browsers treat a backslash as a slash and drop tabs and newlines, so `/\host` and
	// `/<tab>/host` would both leave the site.
	// eslint-disable-next-line no-control-regex
	if (/[\\\u0000-\u001f\u007f]/.test(value)) return '/';

	let url: URL;
	try {
		url = new URL(value, origin);
	} catch {
		return '/';
	}
	if (url.origin !== origin) return '/';

	const path = url.pathname + url.search + url.hash;
	// Dot segments can collapse into a leading `//`, as in `/.//host`.
	if (path.startsWith('//')) return '/';
	if (url.pathname === SIGN_IN || url.pathname.startsWith(`${SIGN_IN}/`)) return '/';
	return path;
}

/** The sign-in address that returns to `path` afterwards. */
export function signInPath(path: string): string {
	return `${SIGN_IN}?next=${encodeURIComponent(path)}`;
}
