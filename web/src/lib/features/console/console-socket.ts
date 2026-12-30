// The browser's end of a server's console socket: one connection that is opened again when
// it drops, and that resumes after the last line it has seen.
import type {
	ErrorCode,
	Job,
	ServerStats,
	ServerStatus,
	SocketCommand,
	SocketMessage
} from '#lib/api/panel.js';
import type { Change } from '#lib/api/changes.js';
import { lineLevel } from './format.js';
import type { Connection, ConsoleEntry, ConsoleLine } from './types.js';

export interface SocketEvents {
	/** Lines not seen before, oldest first, with a marker where some are missing. */
	entries: (added: ConsoleEntry[]) => void;
	state: (status: ServerStatus) => void;
	stats: (stats: ServerStats) => void;
	job: (job: Job) => void;
	change?: (change: Change) => void;
	/** The panel's answer to the last command, when it did not pass it on. */
	refused: (code: ErrorCode, detail: string) => void;
	connection: (state: Connection) => void;
	/**
	 * The socket did not open. A browser is not told why, so this asks the panel another way
	 * and resolves to whether trying again can help.
	 */
	unopened: () => Promise<boolean>;
	/** The panel closed the socket for a reason that trying again does not change. */
	ended: () => void;
}

const FIRST_DELAY_MS = 1000;
const MAX_DELAY_MS = 30_000;
/** A connection that lasted this long counts as working, and the delays start over. */
const STABLE_MS = 5000;
/** A message the panel did not accept, or a session or an access that is gone. */
const POLICY_VIOLATION = 1008;
/** Longer lines are cut, so that what this page holds stays bounded. */
const MAX_TEXT = 8192;

export class ConsoleSocket {
	readonly #url: (after?: number) => string;
	readonly #events: SocketEvents;
	#socket: WebSocket | undefined;
	#timer: ReturnType<typeof setTimeout> | undefined;
	#attempt = 0;
	#lastSeq: number | undefined;
	/** True when the lines missing before the next line already have their marker. */
	#marked = false;
	#openedAt = 0;
	#disposed = false;

	constructor(url: (after?: number) => string, events: SocketEvents) {
		this.#url = url;
		this.#events = events;
	}

	/** The number of the newest line received. */
	get lastSeq(): number | undefined {
		return this.#lastSeq;
	}

	start(): void {
		window.addEventListener('online', this.#hurry);
		document.addEventListener('visibilitychange', this.#hurry);
		this.#events.connection('connecting');
		this.#connect();
	}

	stop(): void {
		this.#disposed = true;
		clearTimeout(this.#timer);
		this.#timer = undefined;
		window.removeEventListener('online', this.#hurry);
		document.removeEventListener('visibilitychange', this.#hurry);
		const socket = this.#socket;
		this.#socket = undefined;
		socket?.close(1000);
	}

	/** Opens the socket again after the panel closed it for good. */
	reconnect(): void {
		if (this.#disposed || this.#socket || this.#timer !== undefined) return;
		this.#attempt = 0;
		this.#events.connection('reconnecting');
		this.#connect();
	}

	/** Sends one command. False when there is no open connection to send it over. */
	send(text: string): boolean {
		if (this.#socket?.readyState !== WebSocket.OPEN) return false;
		const command: SocketCommand = { type: 'command', text };
		this.#socket.send(JSON.stringify(command));
		return true;
	}

	// A wait that is under way ends early when the network or the tab comes back.
	#hurry = (): void => {
		if (this.#timer === undefined || document.hidden) return;
		this.#connect();
	};

	#connect(): void {
		clearTimeout(this.#timer);
		this.#timer = undefined;
		if (this.#disposed) return;

		let socket: WebSocket;
		try {
			socket = new WebSocket(this.#url(this.#lastSeq));
		} catch {
			this.#retry();
			return;
		}
		this.#socket = socket;
		let opened = false;

		socket.addEventListener('open', () => {
			if (socket !== this.#socket) return;
			opened = true;
			this.#openedAt = Date.now();
			this.#events.connection('open');
		});
		socket.addEventListener('message', (event) => {
			if (socket === this.#socket) this.#receive(event.data);
		});
		socket.addEventListener('close', (event) => {
			if (socket !== this.#socket) return;
			this.#socket = undefined;
			void this.#closed(event.code, opened);
		});
	}

	async #closed(code: number, opened: boolean): Promise<void> {
		if (this.#disposed) return;
		if (code === POLICY_VIOLATION) {
			this.#events.connection('closed');
			this.#events.ended();
			return;
		}
		if (opened && Date.now() - this.#openedAt >= STABLE_MS) this.#attempt = 0;
		this.#events.connection('reconnecting');

		if (!opened && !(await this.#events.unopened())) {
			if (!this.#disposed) this.#events.connection('closed');
			return;
		}
		if (this.#disposed || this.#socket || this.#timer !== undefined) return;
		this.#retry();
	}

	#retry(): void {
		const ceiling = Math.min(MAX_DELAY_MS, FIRST_DELAY_MS * 2 ** this.#attempt);
		this.#attempt += 1;
		// Between half and all of it, so browsers that lost the panel together do not all
		// come back together.
		const delay = ceiling * (0.5 + Math.random() / 2);
		this.#timer = setTimeout(() => this.#connect(), delay);
	}

	#receive(data: unknown): void {
		if (typeof data !== 'string') return;
		let message: SocketMessage;
		try {
			message = JSON.parse(data);
		} catch {
			return;
		}
		if (typeof message !== 'object' || message === null) return;

		switch (message.type) {
			case 'console':
				if (Array.isArray(message.lines)) this.#lines(message.lines);
				break;
			case 'skipped':
				if (message.count > 0) {
					this.#marked = true;
					this.#events.entries([
						{ kind: 'skipped', seq: this.#lastSeq ?? 0, count: message.count }
					]);
				}
				break;
			case 'state':
				this.#events.state({
					state: message.state,
					asleep: message.asleep,
					changed_at: message.changed_at,
					started_at: message.started_at,
					exit_code: message.exit_code,
					out_of_memory: message.out_of_memory,
					problem: message.problem
				});
				break;
			case 'stats':
				this.#events.stats({
					at: message.at,
					cpu_percent: message.cpu_percent,
					memory_bytes: message.memory_bytes,
					network_bytes_per_second: message.network_bytes_per_second,
					disk_bytes: message.disk_bytes
				});
				break;
			case 'job':
				if (message.job) this.#events.job(message.job);
				break;
			case 'change':
				if (message.change) this.#events.change?.(message.change);
				break;
			case 'error':
				this.#events.refused(message.code, message.detail);
				break;
			// A kind of message this version does not know is left alone.
		}
	}

	#lines(lines: Extract<SocketMessage, { type: 'console' }>['lines']): void {
		const added: ConsoleEntry[] = [];
		for (const line of lines) {
			if (typeof line?.seq !== 'number' || typeof line.text !== 'string') continue;
			const last = this.#lastSeq;
			// Seen before: a resume may send a line again.
			if (last !== undefined && line.seq <= last) continue;
			if (last !== undefined && line.seq > last + 1 && !this.#marked) {
				added.push({ kind: 'skipped', seq: last, count: line.seq - last - 1 });
			}
			this.#marked = false;
			this.#lastSeq = line.seq;

			const at = Date.parse(line.at);
			const text = line.text.length > MAX_TEXT ? `${line.text.slice(0, MAX_TEXT)}…` : line.text;
			const entry: ConsoleLine = {
				kind: 'line',
				seq: line.seq,
				at: Number.isNaN(at) ? Date.now() : at,
				text
			};
			// The panel sends no level. It is read from the log prefix the line starts with, if any.
			const level = lineLevel(text);
			if (level) entry.level = level;
			added.push(entry);
		}
		if (added.length > 0) this.#events.entries(added);
	}
}
