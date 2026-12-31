// The banners of this person, as `GET /banners` in docs/api/extensions.md gives them.
import { toast } from 'svelte-sonner';
import { request } from '#lib/api/panel.js';
import type { components } from '#lib/api/schema.js';
import { pollWhileVisible, type Poller } from '#lib/poll.js';

export type Banner = components['schemas']['Banner'];

const EVERY_MS = 60_000;

let list = $state<Banner[]>([]);
let poller: Poller | undefined;

export const banners = {
	get list() {
		return list;
	}
};

/** Asks now and then once a minute while the page is visible. Returns what stops it. */
export function watchBanners(): () => void {
	poller = pollWhileVisible(async (signal) => {
		const result = await request<Banner[]>('GET', '/banners', { signal });
		if (!signal.aborted && result.ok) list = result.data;
	}, EVERY_MS);
	return () => {
		poller?.stop();
		poller = undefined;
		list = [];
	};
}

export async function dismissBanner(id: string): Promise<void> {
	const result = await request<void>('POST', `/banners/${encodeURIComponent(id)}/dismiss`);
	// Not found: it is over or gone meanwhile.
	if (!result.ok && result.status !== 404) {
		toast.error('Could not dismiss it. Check your connection and try again.');
		return;
	}
	list = list.filter((banner) => banner.id !== id);
	// An answer that is on its way may still hold it.
	poller?.now();
}
