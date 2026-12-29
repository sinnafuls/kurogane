import { goto } from '$app/navigation';
import { match } from '$app/paths';
import { redirect } from '@sveltejs/kit';

/**
 * Goes to a path on this site, replacing the current history entry. The path must already
 * have passed `safeNext`: the fallback below is a full navigation, which would follow an
 * address on another site.
 */
export async function leaveTo(path: string): Promise<void> {
	try {
		await goto(path, { replace: true });
	} catch {
		// `goto` rejects an address that matches no route. Loading it in full shows the
		// not-found page instead of leaving the visitor where they were.
		location.replace(path);
	}
}

/**
 * The same from inside a `load`, which never returns from it. The path must already have
 * passed `safeNext`.
 */
export async function redirectTo(path: string): Promise<never> {
	if (await match(path)) redirect(307, path);
	// No route has this address. Loading it in full shows the not-found page.
	location.replace(path);
	return new Promise<never>(() => {});
}
