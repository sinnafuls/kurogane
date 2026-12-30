import {
	listNodes,
	listServers,
	powerServer,
	type PowerAction,
	type Result,
	type Server
} from '#lib/api/panel.js';
import { pollWhileVisible, type Poller } from '#lib/poll.js';
import { fleetUsage, hasReadings, summarise } from './from-api.js';
import type { FleetUsage, ServerSummary } from './types.js';

const POLL_MS = 5000;
/** Readings kept for each small graph: three minutes of them. */
const HISTORY = 36;

interface Options {
	/** Only an admin can read the nodes, which the totals come from. */
	admin: boolean;
	onSessionEnded: () => void;
}

/** The server list, asked for again every few seconds while the tab is visible. */
export class LiveServers {
	status = $state<'loading' | 'ready' | 'error'>('loading');
	servers = $state.raw<ServerSummary[]>([]);
	/** Undefined while there is no reading, null when the viewer cannot have one. */
	fleet = $state.raw<FleetUsage | null | undefined>();
	/** The tag the list is narrowed to, or nothing. */
	tag = $state('');
	/** The tags seen on any server, to choose from. */
	tags = $state.raw<string[]>([]);
	/** True when the list is longer than what was fetched. */
	partial = $state(false);
	/** When refreshing fails, the time of the last answer that is still on screen. */
	staleSince = $state<number | null>(null);

	readonly #options: Options;
	// The panel keeps no history, so the graphs show what this page has seen.
	readonly #history = new Map<string, (number | null)[]>();
	readonly #busy = new Set<string>();
	#sampledAt = 0;
	#poller: Poller | undefined;

	constructor(options: Options) {
		this.#options = options;
		this.fleet = options.admin ? undefined : null;
	}

	/** Starts asking. Returns what stops it. */
	start(): () => void {
		const poller = pollWhileVisible((signal) => this.#load(signal), POLL_MS);
		this.#poller = poller;
		return () => poller.stop();
	}

	retry(): void {
		this.status = 'loading';
		this.#poller?.now();
	}

	/** Asks again at once, as after something was done to several servers. */
	refresh(): void {
		this.#poller?.now();
	}

	/** Asks the panel for the servers with this tag only, or for all of them. */
	filterByTag(tag: string): void {
		this.tag = tag;
		this.status = 'loading';
		this.#poller?.now();
	}

	/** Sends a power action. Undefined when one is already on its way for this server. */
	async power(serverId: string, action: PowerAction): Promise<Result<void> | undefined> {
		if (this.#busy.has(serverId)) return undefined;
		this.#busy.add(serverId);
		try {
			const result = await powerServer(serverId, action);
			if (result.ok) this.#poller?.now();
			else if (result.code === 'unauthenticated') this.#options.onSessionEnded();
			return result;
		} finally {
			this.#busy.delete(serverId);
		}
	}

	async #load(signal: AbortSignal): Promise<void> {
		const tag = this.tag;
		const [servers, nodes] = await Promise.all([
			listServers(signal, tag),
			this.#options.admin ? listNodes(signal) : undefined
		]);
		if (signal.aborted) return;

		if (!servers.ok) {
			if (servers.code === 'unauthenticated') this.#options.onSessionEnded();
			else if (this.status === 'ready') this.staleSince ??= this.#sampledAt;
			else this.status = 'error';
			return;
		}

		this.servers = this.#sample(servers.data.items);
		// A narrowed list does not hold every tag, so the last whole one still counts.
		const seen = servers.data.items.flatMap((server) => server.tags);
		this.tags = [...new Set(tag ? [...this.tags, ...seen] : seen)].sort((a, b) =>
			a.localeCompare(b)
		);
		this.partial = servers.data.more;
		if (nodes) this.fleet = nodes.ok ? fleetUsage(nodes.data.items) : undefined;
		this.staleSince = null;
		this.status = 'ready';
	}

	#sample(servers: Server[]): ServerSummary[] {
		const now = Date.now();
		// Time the page did not watch, as while the tab was hidden, is a gap in the graphs.
		const gap = this.#sampledAt > 0 && now - this.#sampledAt > POLL_MS * 2.5;
		this.#sampledAt = now;

		const seen = new Set<string>();
		const summaries = servers.map((server) => {
			seen.add(server.id);
			const reading = hasReadings(server.status.state) ? (server.stats?.cpu_percent ?? null) : null;
			const past = this.#history.get(server.id) ?? [];
			let history = [...past, ...(gap && past.length > 0 ? [null] : []), reading];
			// A server that is off has no line to draw.
			if (history.every((value) => value === null)) history = [];
			history = history.slice(-HISTORY);
			this.#history.set(server.id, history);
			return summarise(server, history);
		});
		for (const id of this.#history.keys()) {
			if (!seen.has(id)) this.#history.delete(id);
		}
		return summaries;
	}
}
