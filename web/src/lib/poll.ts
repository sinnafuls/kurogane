export interface Poller {
	/** Runs the task now, in place of a run that is under way or waiting. */
	now: () => void;
	stop: () => void;
}

/**
 * Runs `task` now and again `interval` milliseconds after each run settles, but only while
 * the tab is visible. A function is asked for the interval after each run. A run is aborted
 * when the tab is hidden, when another takes its place and when the poller stops, so the task
 * must not use an answer once its signal is aborted.
 */
export function pollWhileVisible(
	task: (signal: AbortSignal) => Promise<void>,
	interval: number | (() => number)
): Poller {
	let timer: ReturnType<typeof setTimeout> | undefined;
	let controller: AbortController | undefined;
	let stopped = false;

	function halt() {
		clearTimeout(timer);
		controller?.abort();
	}

	async function run() {
		halt();
		if (stopped) return;
		const own = new AbortController();
		controller = own;
		try {
			await task(own.signal);
		} catch {
			// The next run asks again.
		}
		if (own.signal.aborted || document.hidden) return;
		timer = setTimeout(run, typeof interval === 'number' ? interval : interval());
	}

	function onVisibility() {
		if (document.hidden) halt();
		else void run();
	}

	document.addEventListener('visibilitychange', onVisibility);
	if (!document.hidden) void run();

	return {
		now: () => void run(),
		stop() {
			stopped = true;
			halt();
			document.removeEventListener('visibilitychange', onVisibility);
		}
	};
}
