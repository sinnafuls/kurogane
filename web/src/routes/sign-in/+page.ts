import { redirectTo } from '#lib/auth/navigate.js';
import { safeNext, setupPath } from '#lib/auth/next.js';
import { checkSession } from '#lib/auth/session.js';
import { undrawn } from '#lib/features/undrawn.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const next = safeNext(url.searchParams.get('next'), url.origin);

	// An unreachable panel still gets the form: submitting it says what is wrong.
	const session = await checkSession(fetch);
	if (session.status === 'signed-in') {
		await redirectTo(undrawn && session.setupRequired ? setupPath(next) : next);
	}

	return { next };
};
