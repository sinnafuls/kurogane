import { error, redirect } from '@sveltejs/kit';
import type { User } from '#lib/api/client.js';
import { redirectTo } from '#lib/auth/navigate.js';
import { safeNext, setupPath, signInPath } from '#lib/auth/next.js';
import { checkSession } from '#lib/auth/session.js';
import { undrawn } from '#lib/features/undrawn.js';
import type { PageLoad } from './$types';

export type SetupData = { next: string } & (
	{ reachable: true; user: User } | { reachable: false; user: null }
);

// Where someone sets two-factor up when the sign-in rules ask it of them. Anyone else is sent on.
export const load: PageLoad = async ({ fetch, url }): Promise<SetupData> => {
	if (!undrawn) error(404, 'Not found');

	const next = safeNext(url.searchParams.get('next'), url.origin);
	const session = await checkSession(fetch);

	if (session.status === 'signed-out') redirect(307, signInPath(setupPath(next)));
	if (session.status === 'unreachable') return { reachable: false, user: null, next };
	if (!session.setupRequired) await redirectTo(next);

	return { reachable: true, user: session.user, next };
};
