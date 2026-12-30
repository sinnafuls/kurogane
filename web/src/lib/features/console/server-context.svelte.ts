// The server that its pages share: loaded and polled once, by the layout of /servers/[id].
import { createContext } from 'svelte';
import { extensionsApi, type ServerExtensions } from '#lib/api/extensions.js';
import { getServer, powerServer, type Failure, type Server } from '#lib/api/panel.js';
import { pollWhileVisible, type Poller } from '#lib/poll.js';
import type { LiveConsole } from './live-console.svelte.js';
import type { PowerAction } from './types.js';

const POLL_MS = 5000;

/** What the console page adds to the server's header while it is shown. */
export interface ConsolePage {
	live: LiveConsole;
	power: (action: PowerAction) => void;
	download: () => void;
	reinstall: () => void;
}

export class ServerContext {
	readonly id: string;
	/** Why the last look at the server failed. */
	problem = $state.raw<Failure>();
	/** While the console page is shown, its live state takes the place of the polling here. */
	console = $state.raw<ConsolePage>();

	/** What extensions add to this server's pages. */
	extensions = $state.raw<ServerExtensions>();
	extensionsFailure = $state.raw<Failure>();

	#polled = $state.raw<Server>();
	readonly #onSessionEnded: () => void;
	#poller: Poller | undefined;
	#alive = false;

	constructor(id: string, onSessionEnded: () => void) {
		this.id = id;
		this.#onSessionEnded = onSessionEnded;
	}

	get server(): Server | undefined {
		return this.console?.live.server ?? this.#polled;
	}

	/** For the pages, which are drawn only once the server is known. */
	get loaded(): Server {
		const server = this.server;
		if (!server) throw new Error('No server');
		return server;
	}

	start(): () => void {
		this.#alive = true;
		this.#poll();
		void this.loadExtensions();
		return () => {
			this.#alive = false;
			this.#pause();
		};
	}

	/** Asked for when a page of the server is opened; what was there stays until the answer. */
	loadExtensions = async (): Promise<void> => {
		const result = await extensionsApi.ofServer(this.id);
		if (result.ok) {
			// An answer without its lists, such as one from another version, adds nothing.
			const { items = [], actions = [] } = result.data ?? {};
			this.extensions = { items, actions };
			this.extensionsFailure = undefined;
		} else if (result.code === 'unauthenticated') this.#onSessionEnded();
		else this.extensionsFailure = result;
	};

	/** The page an extension has for this server, if the viewer has it. */
	tab(extension: string) {
		return this.extensions?.items.find(
			(slot) => slot.slot === 'server.tab' && slot.extension === extension
		);
	}

	/** Asks for the server again, after a change to it. */
	refresh = (): void => this.#poller?.now();

	/** A refusal may mean that the session ended or that the server or permissions changed. */
	failed = (failure: Failure): void => {
		if (failure.code === 'unauthenticated') this.#onSessionEnded();
		else if (['forbidden', 'conflict', 'node_offline', 'not_found'].includes(failure.code)) {
			this.refresh();
		}
	};

	/** For pages where any refusal is a reason to look at the server again. */
	refused = (failure: Failure): void => {
		if (failure.code === 'unauthenticated') this.#onSessionEnded();
		else this.refresh();
	};

	async power(action: PowerAction): Promise<void | string> {
		const result = await powerServer(this.id, action);
		if (result.ok) this.refresh();
		else if (result.code === 'unauthenticated') this.#onSessionEnded();
		else return result.message;
	}

	/** Returns what lets go of the console again. */
	attach(console: ConsolePage): () => void {
		this.console = console;
		this.#pause();
		return () => {
			this.#polled = console.live.server ?? this.#polled;
			this.console = undefined;
			// Not at once: the whole layout may be on its way out.
			queueMicrotask(() => {
				if (this.problem?.code !== 'not_found') this.#poll();
			});
		};
	}

	/** The console found that there is no such server for this viewer. */
	gone(): void {
		this.problem = {
			ok: false,
			status: 404,
			code: 'not_found',
			message: 'There is no such server.',
			fields: {}
		};
	}

	#poll(): void {
		if (!this.#alive || this.console || this.#poller) return;
		this.#poller = pollWhileVisible((signal) => this.#load(signal), POLL_MS);
	}

	#pause(): void {
		this.#poller?.stop();
		this.#poller = undefined;
	}

	async #load(signal: AbortSignal): Promise<void> {
		const result = await getServer(this.id, signal);
		if (signal.aborted) return;
		if (result.ok) {
			this.#polled = result.data;
			this.problem = undefined;
		} else if (result.code === 'unauthenticated') this.#onSessionEnded();
		else this.problem = result;
	}
}

export const [getServerContext, setServerContext] = createContext<ServerContext>();
