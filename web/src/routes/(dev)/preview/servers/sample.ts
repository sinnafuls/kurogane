import type { FleetUsage, ServerSummary } from '#lib/features/servers/types.js';

const GB = 1024 ** 3;

/** The signed-in person the preview pretends to have. */
export const viewer = { username: 'sin', is_admin: true };

export const fleet: FleetUsage = {
	nodes: 2,
	cpuCoresUsed: 8.1,
	cpuCores: 24,
	memoryUsedBytes: 18.6 * GB,
	memoryBytes: 64 * GB
};

/** The servers of designs 01 and 27. The addresses are documentation addresses. */
export const servers: ServerSummary[] = [
	{
		id: 'survival-smp',
		name: 'survival-smp',
		template: 'Minecraft (Paper)',
		symbol: 'Mc',
		state: 'running',
		address: '203.0.113.10:25565',
		node: 'london-01',
		cpuPercent: 42,
		cpuLimitPercent: 100,
		cpuHistory: [41, 42, 50, 49, 49, 51, 45, 45, 48, 53, 45, 42],
		memoryBytes: 5.1 * GB,
		memoryLimitBytes: 8 * GB
	},
	{
		id: 'midgard',
		name: 'midgard',
		template: 'Valheim',
		symbol: 'Vh',
		state: 'running',
		address: '203.0.113.10:2456',
		node: 'london-01',
		cpuPercent: 18,
		cpuLimitPercent: 100,
		cpuHistory: [20, 24, 27, 21, 27, 33, 33, 33, 29, 23, 23, 18],
		memoryBytes: 2.8 * GB,
		memoryLimitBytes: 6 * GB
	},
	{
		id: 'palbox',
		name: 'palbox',
		template: 'Palworld',
		symbol: 'Pw',
		state: 'crashed',
		problem: 'Out of memory',
		address: '198.51.100.24:8211',
		node: 'home-lab',
		cpuPercent: null,
		cpuLimitPercent: 100,
		cpuHistory: [],
		memoryBytes: null,
		memoryLimitBytes: 12 * GB
	},
	{
		id: 'megabase',
		name: 'megabase',
		template: 'Factorio',
		symbol: 'Fa',
		state: 'running',
		address: '198.51.100.24:34197',
		node: 'home-lab',
		cpuPercent: 63,
		cpuLimitPercent: 100,
		cpuHistory: [61, 56, 55, 55, 55, 62, 62, 65, 65, 68, 68, 63],
		memoryBytes: 3.4 * GB,
		memoryLimitBytes: 4 * GB
	},
	{
		id: 'weekly-wipe',
		name: 'weekly-wipe',
		template: 'Rust',
		symbol: 'Ru',
		state: 'starting',
		address: '203.0.113.10:28015',
		node: 'london-01',
		cpuPercent: 91,
		cpuLimitPercent: 100,
		cpuHistory: [100, 100, 100, 100, 100, 97, 92, 81, 88, 85, 94, 91],
		memoryBytes: 6.7 * GB,
		memoryLimitBytes: 16 * GB
	},
	{
		id: 'terraria-friends',
		name: 'terraria-friends',
		template: 'Terraria (tShock)',
		symbol: 'Te',
		state: 'running',
		address: '198.51.100.24:7777',
		node: 'home-lab',
		cpuPercent: 4,
		cpuLimitPercent: 100,
		cpuHistory: [5, 6, 4, 2, 4, 4, 6, 6, 3, 4, 5, 4],
		memoryBytes: 0.6 * GB,
		memoryLimitBytes: 2 * GB
	},
	{
		id: 'creative-test',
		name: 'creative-test',
		template: 'Minecraft (Fabric)',
		symbol: 'Mc',
		state: 'offline',
		address: '203.0.113.10:25566',
		node: 'london-01',
		cpuPercent: null,
		cpuLimitPercent: 100,
		cpuHistory: [],
		memoryBytes: null,
		memoryLimitBytes: 4 * GB
	}
];
