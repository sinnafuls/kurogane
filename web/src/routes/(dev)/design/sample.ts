import type { ServerState } from '#lib/types/server.js';

export interface SampleServer {
	name: string;
	game: string;
	symbol: string;
	state: ServerState;
	address: string;
	cpu: number;
	memoryUsed: number;
	memoryLimit: number;
	node: string;
}

/** Sample data for the design page only. The addresses are documentation addresses. */
export const servers: SampleServer[] = [
	{
		name: 'survival-smp',
		game: 'Minecraft (Paper)',
		symbol: 'Mc',
		state: 'running',
		address: '203.0.113.10:25565',
		cpu: 41,
		memoryUsed: 2.1,
		memoryLimit: 4,
		node: 'tokyo-1'
	},
	{
		name: 'creative-build',
		game: 'Minecraft (Fabric)',
		symbol: 'Mc',
		state: 'starting',
		address: '203.0.113.10:25566',
		cpu: 86,
		memoryUsed: 3.4,
		memoryLimit: 4,
		node: 'tokyo-1'
	},
	{
		name: 'rust-monthly',
		game: 'Rust',
		symbol: 'Ru',
		state: 'crashed',
		address: '203.0.113.11:28015',
		cpu: 0,
		memoryUsed: 0,
		memoryLimit: 8,
		node: 'osaka-2'
	},
	{
		name: 'valheim-friends',
		game: 'Valheim',
		symbol: 'Vh',
		state: 'offline',
		address: '203.0.113.12:2456',
		cpu: 0,
		memoryUsed: 0,
		memoryLimit: 6,
		node: 'osaka-2'
	}
];

export const states: ServerState[] = [
	'running',
	'starting',
	'stopping',
	'installing',
	'crashed',
	'install_failed',
	'offline',
	'asleep',
	'unknown'
];

/** Utility classes that hold the keyboard focus ring on a static specimen. */
export const focusRing = 'outline-2 outline-offset-2 outline-copper';
