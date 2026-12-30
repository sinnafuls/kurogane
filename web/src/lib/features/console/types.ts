import type { ServerState } from '#lib/types/server.js';

/** The server as its header shows it on every server page. */
export interface ConsoleServer {
	id: string;
	name: string;
	/** Two letters for the template's element tile. */
	symbol: string;
	/** The template and version, such as the game flavour and its release. */
	template: string;
	state: ServerState;
	/** Why the server needs attention, in a few words. */
	problem?: string;
	/** Host and port players connect to. */
	address: string;
	node: string;
	/** The power actions the viewer may use. Left out, all of them. */
	allowed?: PowerAction[];
	/** Whether the viewer may send commands. Left out, they may. */
	canWrite?: boolean;
	/** Whether Reinstall is offered: the viewer may ask for it and the state allows it. */
	canReinstall?: boolean;
	/** A suspended server is stopped, and closed to everyone but admins. */
	suspended?: boolean;
	/** The title of the change under way, which holds everything but Kill. */
	changing?: string;
	/** What the viewer may do with changes. Left out where the server can have none. */
	changes?: { list: boolean; console: boolean; manage: boolean; bring: boolean };
	/** Whether it has the Software page. */
	software?: boolean;
}

/** The console socket. `closed` means the panel ended it, and it is not opened again unasked. */
export type Connection = 'connecting' | 'open' | 'reconnecting' | 'closed';

/** An install or a reinstall, as far as the console shows it. */
export interface ConsoleJob {
	kind:
		| 'install'
		| 'reinstall'
		| 'delete'
		| 'compress'
		| 'extract'
		| 'backup'
		| 'restore'
		| 'move'
		| 'import'
		| 'clone';
	status: 'pending' | 'running' | 'succeeded' | 'failed';
	/** Percent done, for work that can tell. */
	progress?: number | null;
}

/** Live readings. A null means there is no reading, as when the server is off. */
export interface ConsoleStats {
	/** As the panel sends it, in percent of one core. Shown as a share of the limit. */
	cpuPercent: number | null;
	/** The CPU limit in percent of one core, which is the top of the graph. Zero is no limit. */
	cpuLimitPercent: number;
	/** Recent readings in percent of one core, oldest first. A null is a gap. */
	cpuHistory: (number | null)[];
	memoryBytes: number | null;
	memoryLimitBytes: number;
	memoryHistory: (number | null)[];
	/** Received and sent together. */
	networkBytesPerSecond: number | null;
	networkHistory: (number | null)[];
	diskBytes: number | null;
	diskLimitBytes: number;
	/** When the server last started, in milliseconds since the epoch. */
	startedAt: number | null;
}

export type ConsoleLevel = 'info' | 'warn' | 'error';

/** One line of server output. The text is untrusted. */
export interface ConsoleLine {
	kind: 'line';
	/** Rises by one per line, so a reconnect resumes without gaps or repeats. */
	seq: number;
	/** Milliseconds since the epoch. */
	at: number;
	level?: ConsoleLevel;
	text: string;
	/** A command this page put there, stamped with the browser's clock. */
	local?: boolean;
}

/** Stands in for lines a slow connection did not receive. */
export interface ConsoleSkip {
	kind: 'skipped';
	seq: number;
	count: number;
}

export type ConsoleEntry = ConsoleLine | ConsoleSkip;

export type PowerAction = 'start' | 'restart' | 'stop' | 'kill';
