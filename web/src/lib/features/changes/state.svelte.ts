// The newest change of each server, as far as this browser has heard of it. The pages of a
// server read it to know why its buttons are off.
import { SvelteMap } from 'svelte/reactivity';
import { listChanges, type Change, type ChangeStatus } from '#lib/api/changes.js';

const latest = new SvelteMap<string, Change>();

/** A server has one change at a time, until it is over. */
export const isOpen = (status: ChangeStatus) =>
	!['succeeded', 'failed', 'rolled_back'].includes(status);

export const latestChange = (serverId: string) => latest.get(serverId);

export function openChange(serverId: string): Change | undefined {
	const change = latest.get(serverId);
	return change && isOpen(change.status) ? change : undefined;
}

/** Takes what the panel said. IDs sort by age, so an older change never replaces a newer one. */
export function heardChange(serverId: string, change: Change): void {
	const known = latest.get(serverId);
	if (!known || change.id >= known.id) latest.set(serverId, change);
}

export async function loadChange(serverId: string, signal?: AbortSignal): Promise<void> {
	const result = await listChanges(serverId, signal);
	if (!signal?.aborted && result.ok && result.data[0]) heardChange(serverId, result.data[0]);
}
