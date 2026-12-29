import { redirect } from '@sveltejs/kit';
import { setupPath, signInPath } from '#lib/auth/next.js';
import { checkSession } from '#lib/auth/session.js';
import type { User } from '#lib/api/client.js';
import { undrawn } from '#lib/features/undrawn.js';
import type { LayoutLoad } from './$types';

export type AppLayoutData = { reachable: true; user: User } | { reachable: false; user: null };

// Every page in this group needs a session.
export const load: LayoutLoad = async ({ fetch, url, untrack }): Promise<AppLayoutData> => {
	const session = await checkSession(fetch);

	if (session.status === 'signed-out') {
		// Untracked, so moving between pages of the group does not ask the panel again.
		redirect(307, signInPath(untrack(() => url.pathname + url.search)));
	}
	// Not being able to ask is not the same as being signed out: the layout says so and
	// offers to retry, and nobody is sent to the sign-in form.
	if (session.status === 'unreachable') return { reachable: false, user: null };

	// Until two-factor is set up the panel refuses everything else, so no page here would work.
	if (undrawn && session.setupRequired) {
		redirect(307, setupPath(untrack(() => url.pathname + url.search)));
	}

	return { reachable: true, user: session.user };
};
