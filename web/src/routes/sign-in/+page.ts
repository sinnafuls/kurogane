import { match } from '$app/paths';
import { redirect } from '@sveltejs/kit';
import { safeNext } from '#lib/auth/next.js';
import { checkSession } from '#lib/auth/session.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const next = safeNext(url.searchParams.get('next'), url.origin);

	// An unreachable panel still gets the form: submitting it says what is wrong.
	const session = await checkSession(fetch);
	if (session.status === 'signed-in') {
		if (await match(next)) redirect(307, next);
		// No route has this address. Loading it in full shows the not-found page.
		location.replace(next);
		await new Promise(() => {});
	}

	return { next };
};
