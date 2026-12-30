// Where a run begins and what a line leaves out on screen. Both are plain functions.
import { expect, test } from '@playwright/test';
import type { ServerStatus } from '../src/lib/api/panel';
import { entryRows, entryText, lineLevel } from '../src/lib/features/console/format';
import { nextRun, runEntries, type Run } from '../src/lib/features/console/run';

const time = (seconds: number) => new Date(Date.UTC(2026, 0, 1) + seconds * 1000).toISOString();
const millis = (seconds: number) => Date.parse(time(seconds));

function status(
	state: ServerStatus['state'],
	changed: number,
	started: number | null = null
): ServerStatus {
	return {
		state,
		changed_at: time(changed),
		started_at: started === null ? null : time(started),
		exit_code: null,
		out_of_memory: false,
		asleep: false,
		problem: null
	};
}

/** The run after each status in turn. */
function seen(...statuses: ServerStatus[]): (Run | undefined)[] {
	let run: Run | undefined;
	return statuses.map((next, index) => (run = nextRun(run, statuses[index - 1], next)));
}
const last = (...statuses: ServerStatus[]) => seen(...statuses).at(-1)?.from;

test('a start is measured from when it began, whatever `started_at` still says', () => {
	// While starting, the node still reports when the run before started.
	const runs = seen(status('starting', 100, 10), status('running', 130, 101));
	expect(runs.map((run) => run?.from)).toEqual([millis(95), millis(95)]);
});

test('a `started_at` later than the state itself hides nothing of the run', () => {
	expect(last(status('running', 130, 900))).toBe(millis(125));
});

test('a run is kept through stopping, going off and a node that was away', () => {
	const running = status('running', 130, 101);
	for (const after of [
		status('stopping', 200, 101),
		status('offline', 200),
		status('crashed', 200),
		status('unknown', 130)
	]) {
		expect(last(running, after), after.state).toBe(millis(96));
	}
	expect(last(running, status('unknown', 130), running)).toBe(millis(96));
	// A node that restarted reads `started_at` anew, and nothing else has changed.
	expect(last(running, status('running', 130, 100))).toBe(millis(96));
});

test('a restart after a crash or a stop begins a new run, never before the last one ended', () => {
	const running = status('running', 130, 101);
	expect(last(running, status('crashed', 200), status('starting', 210, 101))).toBe(millis(205));
	// Within the margin, the end of the run before is the boundary.
	expect(last(running, status('offline', 208), status('starting', 210))).toBe(millis(208));
	// The panel noted the end by a clock ahead of the node's.
	expect(last(running, status('offline', 260), status('starting', 210))).toBe(millis(205));
	// The page did not see it go off.
	expect(last(running, status('running', 320, 300))).toBe(millis(295));
});

test('a server first seen off shows everything, as nothing tells its runs apart', () => {
	expect(last(status('offline', 200))).toBeUndefined();
	expect(last(status('crashed', 200))).toBeUndefined();
});

test('install output stays with the start it leads to', () => {
	const install = status('installing', 50);
	const off = status('offline', 80);
	expect(last(install, off, status('starting', 81), status('running', 90, 82))).toBe(millis(45));
	// A failed install seen only afterwards hides nothing.
	expect(last(status('install_failed', 80))).toBe(0);
	// A start much later is a run of its own.
	expect(last(install, off, status('starting', 500))).toBe(millis(495));
});

const line = (at: number, text: string, local?: boolean) =>
	({ kind: 'line', seq: at, at: millis(at), text, local }) as const;

test('the run is cut at its first line, not by the clock of this browser', () => {
	const skip = { kind: 'skipped', seq: 1, count: 3 } as const;
	const entries = [line(1, 'old'), line(500, '> say hi', true), skip, line(100, 'new')];
	expect(runEntries(entries, millis(95))).toEqual([skip, entries[3]]);
	expect(runEntries(entries, millis(900))).toEqual([]);
	expect(runEntries(entries, 0)).toBe(entries);
});

/** The text of a line's row, after the time and the level column, without colours. */
function onScreen(text: string, compact = false): string {
	const entry = { kind: 'line', seq: 1, at: 0, level: lineLevel(text), text } as const;
	const [row] = entryRows(entry, { cols: 200, compact, trim: true });
	// eslint-disable-next-line no-control-regex
	const plain = row.replace(/\x1b\[[\d;]*m/g, '');
	return plain.slice(compact ? 9 : 17);
}

test('a prefix is left out only when it repeats the time and the level', () => {
	for (const prefix of [
		'[13:44:55 INFO]: ',
		'[13:44:55] [INFO]: ',
		'2026-01-01 13:44:55 [INFO] ',
		'[13:44:55 WARN]: ',
		'[13:44:55 WARNING]: ',
		'[ERROR] '
	]) {
		expect(onScreen(`${prefix}text`), prefix).toBe('text');
	}
	for (const whole of [
		'[13:44:55] [Server thread/INFO]: text',
		'[13:44:55 INFO] [Essentials]: text',
		'[13:44:55 SEVERE]: text',
		'[13:44:55 INFO]: ',
		'text [13:44:55 INFO]: more'
	]) {
		const shown = onScreen(whole);
		if (whole.includes('[Essentials]')) expect(shown).toBe('[Essentials]: text');
		else expect(shown.trimEnd(), whole).toBe(whole.trimEnd());
	}
	// A phone has no level column, so only the usual level goes without saying.
	expect(onScreen('[13:44:55 INFO]: text', true)).toBe('text');
	expect(onScreen('[13:44:55 WARN]: text', true)).toBe('[13:44:55 WARN]: text');

	// The download and the accessible text keep the line whole.
	const entry = { kind: 'line', seq: 1, at: 0, level: 'info', text: '[1:00 INFO]: x' } as const;
	expect(entryText(entry)).toContain('INFO [1:00 INFO]: x');
});
