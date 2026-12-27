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
}

/** Live readings. A null means there is no reading, as when the server is off. */
export interface ConsoleStats {
	/** Percent of one core. */
	cpuPercent: number | null;
	/** The CPU limit in percent of one core, which is the top of the graph. */
	cpuLimitPercent: number;
	/** Recent readings, oldest first. A null is a gap. */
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
}

/** Stands in for lines a slow connection did not receive. */
export interface ConsoleSkip {
	kind: 'skipped';
	seq: number;
	count: number;
}

export type ConsoleEntry = ConsoleLine | ConsoleSkip;

export type PowerAction = 'start' | 'restart' | 'stop' | 'kill';
