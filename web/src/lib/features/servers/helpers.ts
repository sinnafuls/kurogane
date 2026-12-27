import type { ServerState } from '#lib/types/server.js';
import type { PowerAction, ServerSummary, StateFilter } from './types.js';

const GIGABYTE = 1024 ** 3;

/** Memory in use, always with one decimal so a column of them lines up. */
export function gigabytesUsed(bytes: number): string {
	return (bytes / GIGABYTE).toFixed(1);
}

/** A memory limit, without a pointless ".0". */
export function gigabytes(bytes: number): string {
	return String(Number((bytes / GIGABYTE).toFixed(1)));
}

export function percent(value: number): string {
	return `${Math.round(value)}%`;
}

export function cores(value: number): string {
	return String(Number(value.toFixed(1)));
}

const groups: Record<ServerState, Exclude<StateFilter, 'all'>> = {
	running: 'running',
	starting: 'running',
	stopping: 'running',
	offline: 'offline',
	asleep: 'offline',
	installing: 'offline',
	crashed: 'attention',
	install_failed: 'attention',
	unknown: 'attention'
};

export function matchesFilter(server: ServerSummary, filter: StateFilter, query: string): boolean {
	if (filter !== 'all' && groups[server.state] !== filter) return false;
	const text = query.trim().toLowerCase();
	if (!text) return true;
	return server.name.toLowerCase().includes(text) || server.address.toLowerCase().includes(text);
}

export function needsAttention(server: ServerSummary): boolean {
	return groups[server.state] === 'attention';
}

/** A few words for the summary, such as "crashed". */
export function attentionReason(state: ServerState): string {
	if (state === 'install_failed') return 'failed to install';
	if (state === 'unknown') return 'cannot be reached';
	return 'crashed';
}

// Lower comes first: broken, unreachable, changing, running, off.
const urgency: Record<ServerState, number> = {
	crashed: 0,
	install_failed: 0,
	unknown: 1,
	starting: 2,
	stopping: 2,
	installing: 2,
	running: 3,
	offline: 4,
	asleep: 4
};

/** Problems first, otherwise in the order given. */
export function byUrgency(servers: ServerSummary[]): ServerSummary[] {
	return servers
		.map((server, index) => ({ server, index }))
		.sort((a, b) => urgency[a.server.state] - urgency[b.server.state] || a.index - b.index)
		.map(({ server }) => server);
}

export function powerActions(state: ServerState): PowerAction[] {
	switch (state) {
		case 'running':
			return ['restart', 'stop'];
		case 'starting':
			return ['stop'];
		case 'offline':
		case 'asleep':
		case 'crashed':
			return ['start'];
		default:
			return [];
	}
}
