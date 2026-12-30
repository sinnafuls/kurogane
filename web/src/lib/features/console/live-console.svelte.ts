import {
	consoleSocketUrl,
	getServer,
	powerServer,
	reinstallServer,
	type ErrorCode,
	type Failure,
	type Job,
	type PowerAction,
	type Result,
	type Server,
	type ServerStats,
	type ServerStatus
} from '#lib/api/panel.js';
import { heardChange } from '#lib/features/changes/state.svelte.js';
import { hasReadings } from '#lib/features/servers/from-api.js';
import { pollWhileVisible, type Poller } from '#lib/poll.js';
import { ConsoleSocket } from './console-socket.js';
import { nextRun, type Run } from './run.js';
import type { Connection, ConsoleEntry, ConsoleStats } from './types.js';

/** Entries kept, which is also what the terminal can scroll back through. */
const MAX_ENTRIES = 5000;
/** Lines that arrive within this time are drawn together. */
const FLUSH_MS = 50;
/** Readings kept for each graph. */
const HISTORY = 120;
/** How long readings stay on screen after the connection is lost. */
const STALE_MS = 5000;
const POLL_MS = 5000;
const MAX_COMMAND = 1024;

interface Options {
	serverId: string;
	/** A suspended server's console is closed to everyone else. */
	admin: boolean;
	onSessionEnded: () => void;
	/** The panel did not pass on the last command. */
	onRefused: (code: ErrorCode, detail: string) => void;
}

type Readings = Pick<
	ConsoleStats,
	| 'cpuPercent'
	| 'cpuHistory'
	| 'memoryBytes'
	| 'memoryHistory'
	| 'networkBytesPerSecond'
	| 'networkHistory'
	| 'diskBytes'
>;

/** A server that is off has no readings but still uses its disk. */
function noReadings(diskBytes: number | null): Readings {
	return {
		cpuPercent: null,
		cpuHistory: [],
		memoryBytes: null,
		memoryHistory: [],
		networkBytesPerSecond: null,
		networkHistory: [],
		diskBytes
	};
}

function validCommand(text: string): boolean {
	const length = [...text].length;
	// eslint-disable-next-line no-control-regex
	return length >= 1 && length <= MAX_COMMAND && !/[\u0000-\u001f\u007f-\u009f]/.test(text);
}

/** One server with its console: what the console page shows, kept current over the socket. */
export class LiveConsole {
	/** `missing` when there is no such server for this viewer. */
	phase = $state<'loading' | 'ready' | 'error' | 'missing'>('loading');
	server = $state.raw<Server>();
	/** Null while this viewer has no socket, because the console is not theirs to read. */
	connection = $state<Connection | null>('connecting');
	/** Oldest first. */
	entries = $state.raw<ConsoleEntry[]>([]);
	/** The last install, reinstall or delete the panel told this page about. */
	job = $state.raw<Job>();

	#readings = $state.raw<Readings>(noReadings(null));
	/** The current or last run, as far as this page has seen the server's state. */
	#run = $state.raw<Run>();

	/** Where the output of that run begins. Zero when it cannot be told. */
	get runFrom(): number {
		return this.#run?.from ?? 0;
	}

	readonly stats = $derived.by((): ConsoleStats | undefined => {
		const server = this.server;
		if (!server) return undefined;
		const started = hasReadings(server.status.state) ? server.status.started_at : null;
		return {
			...this.#readings,
			cpuLimitPercent: server.limits.cpu_percent,
			memoryLimitBytes: server.limits.memory_bytes,
			diskLimitBytes: server.limits.disk_bytes,
			startedAt: started ? Date.parse(started) : null
		};
	});

	readonly #options: Options;
	#alive = false;
	#socket: ConsoleSocket | undefined;
	#poller: Poller | undefined;
	#pending: ConsoleEntry[] = [];
	#flushTimer: ReturnType<typeof setTimeout> | undefined;
	#staleTimer: ReturnType<typeof setTimeout> | undefined;
	/** True when readings were missed, which the graphs show as a gap. */
	#gap = false;
	#busy = false;

	constructor(options: Options) {
		this.#options = options;
	}

	/** Loads the server and opens its console. Returns what closes it. */
	start(): () => void {
		this.#alive = true;
		void this.#load();
		return () => this.#stop();
	}

	retry(): void {
		this.phase = 'loading';
		void this.#load();
	}

	/** Opens the console again after the panel closed it. */
	reconnect(): void {
		this.#socket?.reconnect();
	}

	/** Sends a power action. Undefined when one is already on its way. */
	async power(action: PowerAction): Promise<Result<void> | undefined> {
		if (this.#busy) return undefined;
		this.#busy = true;
		try {
			const result = await powerServer(this.#options.serverId, action);
			if (result.ok) this.#poller?.now();
			else if (result.code === 'unauthenticated') this.#options.onSessionEnded();
			return result;
		} finally {
			this.#busy = false;
		}
	}

	async reinstall(name: string): Promise<Result<{ job: Job }>> {
		const result = await reinstallServer(this.#options.serverId, name);
		if (result.ok) {
			this.job = result.data.job;
			this.#poller?.now();
		} else if (result.code === 'unauthenticated') this.#options.onSessionEnded();
		return result;
	}

	/** Sends one command and shows it among the output. */
	send(command: string): 'sent' | 'invalid' | 'offline' {
		if (!validCommand(command)) return 'invalid';
		if (!this.#socket?.send(command)) return 'offline';
		const seq = this.#socket.lastSeq ?? 0;
		this.#queue([{ kind: 'line', seq, at: Date.now(), text: `> ${command}`, local: true }]);
		return 'sent';
	}

	#stop(): void {
		this.#alive = false;
		this.#socket?.stop();
		this.#socket = undefined;
		this.#poller?.stop();
		this.#poller = undefined;
		clearTimeout(this.#flushTimer);
		clearTimeout(this.#staleTimer);
	}

	async #load(): Promise<void> {
		const result = await getServer(this.#options.serverId);
		if (!this.#alive) return;
		if (!result.ok) {
			this.#failed(result);
			return;
		}
		this.#accept(result.data);
		this.phase = 'ready';
		if (this.#canRead(result.data)) this.#connect();
		else this.#watch();
	}

	#canRead(server: Server): boolean {
		if (server.suspended && !this.#options.admin) return false;
		return server.permissions.includes('console.read');
	}

	#failed(failure: Failure): void {
		if (failure.code === 'unauthenticated') {
			this.#options.onSessionEnded();
			return;
		}
		const gone =
			failure.code === 'not_found' ||
			failure.code === 'validation_failed' ||
			failure.code === 'bad_request' ||
			(failure.code === 'forbidden' && this.phase !== 'ready');
		if (gone) {
			this.#stop();
			this.phase = 'missing';
		} else if (this.phase !== 'ready') this.phase = 'error';
	}

	/** Takes the server as the panel describes it over HTTP. */
	#accept(server: Server): void {
		this.#run = nextRun(this.#run, this.server?.status, server.status);
		this.server = server;
		if (!hasReadings(server.status.state)) {
			this.#readings = noReadings(server.stats?.disk_bytes ?? this.#readings.diskBytes);
		} else if (server.stats && this.connection !== 'open') this.#sample(server.stats);
	}

	#connect(): void {
		this.#poller?.stop();
		this.#poller = undefined;
		const socket = new ConsoleSocket((after) => consoleSocketUrl(this.#options.serverId, after), {
			entries: (added) => this.#queue(added),
			state: (status) => this.#status(status),
			stats: (stats) => this.#sample(stats),
			job: (job) => (this.job = job),
			change: (change) => heardChange(this.#options.serverId, change),
			refused: (code, detail) => this.#options.onRefused(code, detail),
			connection: (state) => this.#connection(state),
			unopened: () => this.#unopened(),
			ended: () => void this.#ended()
		});
		this.#socket = socket;
		socket.start();
	}

	/** Without a console there is no socket, so the state is asked for now and then. */
	#watch(): void {
		this.#socket?.stop();
		this.#socket = undefined;
		clearTimeout(this.#staleTimer);
		this.connection = null;
		if (this.#poller) return;
		this.#poller = pollWhileVisible(async (signal) => {
			const result = await getServer(this.#options.serverId, signal);
			if (signal.aborted || !this.#alive) return;
			if (!result.ok) {
				this.#failed(result);
				return;
			}
			this.#accept(result.data);
			if (this.#canRead(result.data)) this.#connect();
		}, POLL_MS);
	}

	#connection(state: Connection): void {
		this.connection = state;
		clearTimeout(this.#staleTimer);
		if (state === 'open') return;
		// Before the first connection nothing has been missed yet.
		if (state !== 'connecting') this.#gap = true;
		// A short break keeps the figures. After a longer one they would be wrong.
		this.#staleTimer = setTimeout(() => {
			this.#readings = {
				...this.#readings,
				cpuPercent: null,
				memoryBytes: null,
				networkBytesPerSecond: null
			};
		}, STALE_MS);
	}

	/** The socket did not open, which looks the same to a browser whatever the reason. */
	async #unopened(): Promise<boolean> {
		const result = await getServer(this.#options.serverId);
		if (!this.#alive) return false;
		if (result.ok) {
			this.#accept(result.data);
			if (this.#canRead(result.data)) return true;
			this.#watch();
			return false;
		}
		if (result.code === 'forbidden') {
			this.#watch();
			return false;
		}
		this.#failed(result);
		// The panel is away or busy, or this user has too many consoles open: try again later.
		return this.#alive && this.phase === 'ready';
	}

	/** The panel closed the socket and does not want it back. Find out why. */
	async #ended(): Promise<void> {
		const result = await getServer(this.#options.serverId);
		if (!this.#alive) return;
		if (result.ok) {
			this.#accept(result.data);
			// With the access intact the console stays closed until it is asked for again.
			if (!this.#canRead(result.data)) this.#watch();
		} else if (result.code === 'forbidden') this.#watch();
		else this.#failed(result);
	}

	#status(status: ServerStatus): void {
		if (!this.server) return;
		this.#run = nextRun(this.#run, this.server.status, status);
		this.server = { ...this.server, status };
		if (!hasReadings(status.state)) this.#readings = noReadings(this.#readings.diskBytes);
	}

	#sample(stats: ServerStats): void {
		const last = this.#readings;
		if (this.server && !hasReadings(this.server.status.state)) {
			this.#readings = noReadings(stats.disk_bytes);
			return;
		}
		const gap = this.#gap && last.cpuHistory.length > 0;
		this.#gap = false;
		const add = (history: (number | null)[], value: number) =>
			[...history, ...(gap ? [null] : []), value].slice(-HISTORY);
		this.#readings = {
			cpuPercent: stats.cpu_percent,
			cpuHistory: add(last.cpuHistory, stats.cpu_percent),
			memoryBytes: stats.memory_bytes,
			memoryHistory: add(last.memoryHistory, stats.memory_bytes),
			networkBytesPerSecond: stats.network_bytes_per_second,
			networkHistory: add(last.networkHistory, stats.network_bytes_per_second),
			diskBytes: stats.disk_bytes
		};
	}

	#queue(added: ConsoleEntry[]): void {
		this.#pending.push(...added);
		// More than the page keeps would be dropped at once anyway.
		if (this.#pending.length > MAX_ENTRIES) {
			this.#pending.splice(0, this.#pending.length - MAX_ENTRIES);
		}
		this.#flushTimer ??= setTimeout(() => this.#flush(), FLUSH_MS);
	}

	#flush(): void {
		this.#flushTimer = undefined;
		const all = this.entries.concat(this.#pending);
		this.#pending = [];
		this.entries = all.length > MAX_ENTRIES ? all.slice(-MAX_ENTRIES) : all;
	}
}
