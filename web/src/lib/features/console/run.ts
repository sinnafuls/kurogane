// Which part of the output held belongs to the current run, or to the last one. All that
// tells them apart is the time of a line against the times of the server's state.
import type { ServerStatus } from '#lib/api/panel.js';
import type { ConsoleEntry } from './types.js';

export interface Run {
	/** Lines from this time on are the run's. Zero when nothing is to be left out. */
	from: number;
	/** `started_at` as the run was last seen, once it can be trusted. */
	startedAt: string | null;
	over: boolean;
	/** True after an install, whose output stays with a start that follows at once. */
	installed: boolean;
}

/**
 * The daemon notes `started_at` once Docker has started the container, by when its first
 * lines may be printed already. It also says a few things just before a start begins.
 */
const MARGIN_MS = 5000;
/** A start this soon after an install is the one the install led to. */
const AFTER_INSTALL_MS = 10_000;

const isLive = (state: ServerStatus['state']) =>
	state === 'starting' || state === 'running' || state === 'stopping';

/** The run after the server's state changed from `previous` to `status`. */
export function nextRun(
	run: Run | undefined,
	previous: ServerStatus | undefined,
	status: ServerStatus
): Run | undefined {
	const state = status.state;
	// Install output is all shown, unless this page knows when the install began.
	if (state === 'created' || state === 'installing' || state === 'install_failed') {
		const begins = state === 'installing' && previous?.state !== 'installing';
		const since = begins ? Date.parse(status.changed_at) - MARGIN_MS : Number.NaN;
		const from = since > 0 ? since : run?.installed ? run.from : 0;
		return { from, startedAt: null, over: true, installed: true };
	}
	if (!isLive(state)) return run && { ...run, over: true };

	// While it starts, `started_at` may still be the one of the run before.
	const startedAt = state === 'starting' ? null : status.started_at;
	const startsAnew = state === 'starting' && previous?.state !== 'starting';
	if (run && !run.over && !startsAnew) {
		// A daemon that restarted reads `started_at` anew, but the state has not changed.
		const same =
			!run.startedAt ||
			!startedAt ||
			run.startedAt === startedAt ||
			previous?.changed_at === status.changed_at;
		if (same) return { ...run, startedAt };
	}
	// The same run again, after its node was away.
	if (run && startedAt && run.startedAt === startedAt) return { ...run, over: false };

	// A daemon that could not ask Docker says it started just now, so the earlier time counts.
	const changed = Date.parse(status.changed_at);
	const began = startedAt ? Math.min(Date.parse(startedAt), changed) : changed;
	if (Number.isNaN(began)) return undefined;
	// Only these say when the run before had ended.
	const ended =
		previous?.state === 'offline' || previous?.state === 'crashed'
			? Date.parse(previous.changed_at)
			: Number.NaN;
	const follows = run?.installed && (Number.isNaN(ended) || began - ended < AFTER_INSTALL_MS);
	// An end after the beginning comes from the panel's clock, not the node's, and says nothing.
	const floor = ended <= began ? ended : 0;
	const from = follows ? run.from : Math.max(began - MARGIN_MS, floor);
	return { from, startedAt, over: false, installed: false };
}

/** The entries from the first line of the run on. Without a run, all of them. */
export function runEntries(entries: ConsoleEntry[], from: number): ConsoleEntry[] {
	if (from <= 0) return entries;
	// A command shown by this page carries the browser's clock, so it is not measured.
	let first = entries.findIndex(
		(entry) => entry.kind === 'line' && !entry.local && entry.at >= from
	);
	if (first < 0) return [];
	// Lines that were missed just before belong to the run as much as to the one before.
	if (entries[first - 1]?.kind === 'skipped') first -= 1;
	return first === 0 ? entries : entries.slice(first);
}
