import type { ServerState } from '#lib/types/server.js';

/** One server as the list shows it. */
export interface ServerSummary {
	id: string;
	name: string;
	/** The template's name, such as the game and its flavour. */
	template: string;
	/** Two letters for the template's element tile. */
	symbol: string;
	state: ServerState;
	/** Why the server needs attention, in a few words. */
	problem?: string;
	/** Host and port players connect to. */
	address: string;
	node: string;
	/** As the panel sends it, in percent of one core. Shown as a share of the limit. Null when there is no reading. */
	cpuPercent: number | null;
	/** The CPU limit in percent of one core, which is the top of the graph. Zero is no limit. */
	cpuLimitPercent: number;
	/** Recent CPU readings in percent of one core, oldest first. A null is a gap. */
	cpuHistory: (number | null)[];
	memoryBytes: number | null;
	memoryLimitBytes: number;
	tags?: string[];
	/** A suspended server is stopped, and closed to everyone but admins. */
	suspended?: boolean;
	/** The power actions the viewer may use. Left out, all of them. */
	allowed?: (PowerAction | 'kill')[];
	/** Whether the viewer may send it commands. */
	mayCommand?: boolean;
}

/** Totals across the nodes the viewer can see. */
export interface FleetUsage {
	nodes: number;
	cpuCoresUsed: number;
	cpuCores: number;
	memoryUsedBytes: number;
	memoryBytes: number;
}

/** The servers picked for an action on several. */
export interface Selection {
	ids: ReadonlySet<string>;
	set: (id: string, on: boolean) => void;
}

export type PowerAction = 'start' | 'restart' | 'stop';

export type StateFilter = 'all' | 'running' | 'offline' | 'attention';

export type ListView = 'rows' | 'cards';
