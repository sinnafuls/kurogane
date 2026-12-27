import { listNodes, type Node } from '#lib/api/panel.js';
import { pollWhileVisible, type Poller } from '#lib/poll.js';

const POLL_MS = 5000;

interface Options {
	onSessionEnded: () => void;
}

/** The nodes, asked for again every few seconds while the tab is visible. */
export class LiveNodes {
	/** `missing` when the panel says there is no such page for this viewer. */
	status = $state<'loading' | 'ready' | 'error' | 'missing'>('loading');
	nodes = $state.raw<Node[]>([]);
	/** True when there are more nodes than were fetched. */
	partial = $state(false);
	/** When refreshing fails, the time of the last answer that is still on screen. */
	staleSince = $state<number | null>(null);

	readonly #options: Options;
	#sampledAt = 0;
	#poller: Poller | undefined;

	constructor(options: Options) {
		this.#options = options;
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

	/** Asks now, after something changed. */
	refresh(): void {
		this.#poller?.now();
	}

	/** Takes a deleted node off the list without waiting for the next answer. */
	remove(nodeId: string): void {
		this.nodes = this.nodes.filter((node) => node.id !== nodeId);
		this.#poller?.now();
	}

	async #load(signal: AbortSignal): Promise<void> {
		const result = await listNodes(signal);
		if (signal.aborted) return;

		if (!result.ok) {
			if (result.code === 'unauthenticated') this.#options.onSessionEnded();
			else if (result.code === 'not_found') this.status = 'missing';
			else if (this.status === 'ready') this.staleSince ??= this.#sampledAt;
			else this.status = 'error';
			return;
		}

		this.#sampledAt = Date.now();
		this.nodes = result.data.items;
		this.partial = result.data.more;
		this.staleSince = null;
		this.status = 'ready';
	}
}
