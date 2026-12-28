// Paths as the files API writes them, where `/` is the server's directory.

export function join(directory: string, name: string): string {
	return directory === '/' ? `/${name}` : `${directory}/${name}`;
}

export function parentOf(path: string): string {
	return path.slice(0, path.lastIndexOf('/')) || '/';
}

export function nameOf(path: string): string {
	return path.slice(path.lastIndexOf('/') + 1);
}

/** A path from the address bar, which anyone can write. */
export function cleanPath(path: string | null): string {
	const parts = (path ?? '').split('/').filter((part) => part && part !== '.' && part !== '..');
	return `/${parts.join('/')}`;
}

/** What is wrong with a name someone typed, or nothing. */
export function nameProblem(name: string): string | undefined {
	if (!name) return 'Type a name.';
	if (name === '.' || name === '..') return 'That name is not allowed.';
	if (name.includes('/')) return 'A name cannot contain a slash.';
	if (new TextEncoder().encode(name).length > 255) return 'That name is too long.';
	return undefined;
}
