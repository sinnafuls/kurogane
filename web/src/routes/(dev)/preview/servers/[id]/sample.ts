import type {
	ConsoleEntry,
	ConsoleLevel,
	ConsoleServer,
	ConsoleStats
} from '#lib/features/console/types.js';
import { servers, viewer } from '../sample.js';

export { viewer };

export interface ConsoleSample {
	server: ConsoleServer;
	stats: ConsoleStats;
	entries: ConsoleEntry[];
}

const GB = 1024 ** 3;
const MB = 1024 ** 2;
const HOUR = 3_600_000;

const lastLogTime = '21:23:45';

/**
 * A time on the latest day the whole sample log is in the past, so the log reads the same
 * on any day and never runs ahead of the clock.
 */
function today(time: string): number {
	const at = (text: string) => {
		const [hours, minutes, seconds] = text.split(':').map(Number);
		const date = new Date();
		date.setHours(hours, minutes, seconds, 0);
		return date;
	};
	const date = at(time);
	if (at(lastLogTime).getTime() > Date.now()) date.setDate(date.getDate() - 1);
	return date.getTime();
}

type Row = [time: string, level: ConsoleLevel, text: string];

function lines(rows: Row[], firstSeq = 1): ConsoleEntry[] {
	return rows.map(([time, level, text], index) => ({
		kind: 'line',
		seq: firstSeq + index,
		at: today(time),
		level,
		text
	}));
}

/** The log of designs 04 and 28. */
const survivalLog: Row[] = [
	['21:04:11', 'info', 'Starting minecraft server version 1.21.8'],
	['21:04:11', 'info', 'Loading properties'],
	['21:04:12', 'info', 'Default game type: SURVIVAL'],
	['21:04:12', 'info', 'Starting Minecraft server on *:25565'],
	['21:04:14', 'warn', 'Can’t keep up! Is the server overloaded? Running 2140ms behind'],
	['21:04:19', 'info', 'Preparing level "world"'],
	['21:04:23', 'info', 'Preparing spawn area: 84%'],
	['21:04:24', 'info', 'Done (12.804s)! For help, type "help"'],
	['21:06:40', 'info', 'ironfox joined the game'],
	['21:07:02', 'info', 'ironfox: is the nether reset yet?'],
	['21:09:15', 'info', 'quartzlily joined the game'],
	['21:12:48', 'info', 'quartzlily has made the advancement [Diamonds!]'],
	['21:20:00', 'info', 'Saving the game (this may take a moment!)'],
	['21:20:01', 'info', 'Saved the game'],
	['21:21:16', 'info', 'quartzlily: found a stronghold at -1180, 640'],
	['21:21:52', 'info', 'ironfox: on my way'],
	['21:22:30', 'info', 'ironfox was slain by Enderman'],
	['21:22:41', 'info', 'ironfox: never mind'],
	['21:23:08', 'warn', 'quartzlily moved too quickly! 11.2, -4.0, 9.7'],
	['21:23:35', 'info', 'quartzlily has made the advancement [Eye Spy]']
];

const genericLog: Row[] = [
	['20:58:02', 'info', 'Starting the server'],
	['20:58:09', 'info', 'Loading the world'],
	['20:58:21', 'info', 'Listening for players'],
	['21:02:47', 'info', 'A player connected']
];

const crashLog: Row[] = [
	['21:23:41', 'warn', 'Memory use is at 97% of the limit'],
	['21:23:44', 'error', 'java.lang.OutOfMemoryError: Java heap space'],
	[
		'21:23:44',
		'error',
		'    at net.minecraft.server.MinecraftServer.tick(MinecraftServer.java:1142)'
	],
	['21:23:45', 'error', 'The server was killed because it ran out of memory'],
	['21:23:45', 'error', 'The server crashed with exit code 137']
];

const stoppedLog: Row[] = [
	['18:40:12', 'info', 'Stopping the server'],
	['18:40:15', 'info', 'Saved the world'],
	['18:40:16', 'info', 'The server stopped']
];

/** The log of design 04 with its crash added, for `?state=crashed`. */
export function crashedEntries(): ConsoleEntry[] {
	return lines([...survivalLog, ...crashLog]);
}

/** The log of design 04 as a slow connection receives it, for `?state=skipped`. */
export function skippedEntries(): ConsoleEntry[] {
	const all = lines(survivalLog);
	const skipped = 128;
	const tail = all.slice(11).map((entry) => ({ ...entry, seq: entry.seq + skipped }));
	return [...all.slice(0, 11), { kind: 'skipped', seq: 12, count: skipped }, ...tail];
}

const idle = {
	cpuPercent: null,
	cpuHistory: [],
	memoryBytes: null,
	memoryHistory: [],
	networkBytesPerSecond: null,
	networkHistory: [],
	startedAt: null
} satisfies Partial<ConsoleStats>;

/** The readings of a server that is off or cannot be reached. */
export function withoutReadings(stats: ConsoleStats): ConsoleStats {
	return { ...stats, ...idle };
}

/** The figures of design 04. CPU is in percent of one core, so 42.3% of four cores is 169.2. */
function survivalStats(): ConsoleStats {
	return {
		cpuPercent: 169.2,
		cpuLimitPercent: 400,
		cpuHistory: [
			225, 256, 287, 287, 287, 287, 225, 220, 279, 287, 287, 236, 232, 199, 204, 215, 151, 131, 131,
			169.2
		],
		memoryBytes: 5.1 * GB,
		memoryLimitBytes: 8 * GB,
		memoryHistory: [
			5.0, 5.2, 5.1, 5.2, 5.1, 5.0, 5.1, 4.9, 5.0, 4.9, 5.1, 5.0, 5.2, 5.2, 5.3, 5.2, 5.2, 5.3, 5.2,
			5.1
		].map((value) => value * GB),
		networkBytesPerSecond: 1.8 * MB,
		networkHistory: [
			3.1, 2.8, 2.6, 2.1, 1.6, 1.5, 1.6, 1.4, 1.5, 1.7, 1.5, 1.9, 1.8, 1.7, 1.6, 1.6, 1.9, 1.5, 2.1,
			1.8
		].map((value) => value * MB),
		diskBytes: 11.4 * GB,
		diskLimitBytes: 40 * GB,
		startedAt: Date.now() - 78 * HOUR - 19 * 60_000
	};
}

/** The console of a server from the list preview, or nothing for an id that is not there. */
export function find(id: string): ConsoleSample | undefined {
	const summary = servers.find((server) => server.id === id);
	if (!summary) return undefined;

	const server: ConsoleServer = {
		id: summary.id,
		name: summary.name,
		symbol: summary.symbol,
		template: summary.template,
		state: summary.state,
		problem: summary.problem,
		address: summary.address,
		node: summary.node
	};

	if (id === servers[0].id) {
		return {
			server: { ...server, template: 'Paper 1.21.8' },
			stats: survivalStats(),
			entries: lines(survivalLog)
		};
	}

	const limits = {
		cpuLimitPercent: summary.cpuLimitPercent,
		memoryLimitBytes: summary.memoryLimitBytes,
		diskBytes: summary.memoryLimitBytes * 1.5,
		diskLimitBytes: summary.memoryLimitBytes * 5
	};

	if (summary.cpuPercent === null || summary.memoryBytes === null) {
		const log = summary.state === 'crashed' ? [...genericLog, ...crashLog.slice(3)] : stoppedLog;
		return { server, stats: { ...limits, ...idle }, entries: lines(log) };
	}

	const memory = summary.memoryBytes;
	return {
		server,
		stats: {
			...limits,
			cpuPercent: summary.cpuPercent,
			cpuHistory: summary.cpuHistory,
			memoryBytes: memory,
			memoryHistory: summary.cpuHistory.map((_, index) => memory * (0.96 + (index % 4) * 0.01)),
			networkBytesPerSecond: 0.4 * MB,
			networkHistory: summary.cpuHistory.map((value) => (value === null ? null : value * 8192)),
			startedAt: Date.now() - 5 * HOUR - 42 * 60_000
		},
		entries: lines(genericLog)
	};
}
