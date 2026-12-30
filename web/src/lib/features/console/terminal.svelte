<!--
	Server output in xterm, loaded on demand. It shows output only: nothing typed here goes
	anywhere, Tab moves on, and the arrow and page keys scroll. Rows are wrapped by
	format.ts for the current width, so a resize redraws them. It draws with WebGL where the
	browser can, and with xterm's DOM renderer where it cannot.
-->
<script lang="ts">
	import { appearance } from '#lib/appearance.svelte.js';
	import ArrowDownIcon from '@lucide/svelte/icons/arrow-down';
	import type { FitAddon } from '@xterm/addon-fit';
	import type { WebglAddon } from '@xterm/addon-webgl';
	import type { ITheme, Terminal } from '@xterm/xterm';
	import { onMount } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { Button } from '#lib/components/ui/button/index.js';
	import {
		entryMatches,
		entryRows,
		entryText,
		FULL_RESET,
		HIDE_CURSOR,
		OFFLINE_TEXT,
		offlineRow
	} from './format.js';
	import type { ConsoleEntry } from './types.js';

	interface Props {
		entries: ConsoleEntry[];
		/** The accessible name, such as "Live output". */
		label: string;
		/** The phone layout: smaller text, no level column, newest lines at the bottom. */
		compact: boolean;
		/** Shows only the lines that contain this text. */
		query?: string;
		/** Changes when `entries` begin somewhere else, which redraws them. */
		from?: number;
		/** Ends the output with the row that says the server is off. */
		offline?: boolean;
		/** Whether output from before is shown. Left out, none is held. */
		earlier?: boolean;
		onEarlier?: () => void;
	}

	let {
		entries,
		label,
		compact,
		query = '',
		from = 0,
		offline = false,
		earlier,
		onEarlier
	}: Props = $props();

	const shown = $derived(
		query.trim() ? entries.filter((entry) => entryMatches(entry, query)) : entries
	);

	const SCROLLBACK = 5000;
	/** How many of the newest entries a screen reader is given. */
	const SPOKEN = 40;
	/** How often they are given at most. Each time is a layout, and none is read that fast. */
	const SPOKEN_MS = 250;
	/** A redraw goes through every line, so a window being resized waits until it rests. */
	const RESIZE_MS = 100;
	/** How long a step of the wheel or a key takes to arrive. */
	const SCROLL_MS = 120;
	/** How long without output until scrolling glides again. */
	const QUIET_MS = 250;

	// Follows the setting when it changes.
	const still = new MediaQuery('(prefers-reduced-motion: reduce)');
	/**
	 * True while output arrives. xterm drops a glide that has not yet moved by a row when a line
	 * comes in, so scrolling up a busy console would do nothing. It scrolls at once then.
	 */
	let flowing = $state(false);
	let quiet: ReturnType<typeof setTimeout> | undefined;
	const glide = $derived(still.current || flowing ? 0 : SCROLL_MS);

	function flows() {
		flowing = true;
		clearTimeout(quiet);
		quiet = setTimeout(() => (flowing = false), QUIET_MS);
	}
	onMount(() => () => clearTimeout(quiet));

	const metrics = $derived(compact ? { size: 12, row: 22 } : { size: 13, row: 22 });

	let host: HTMLDivElement | undefined = $state();
	let terminal: Terminal | undefined = $state.raw();
	let fit: FitAddon | undefined;
	let cols = $state(0);
	let rows = $state(0);
	/** True while the view is above the newest line. */
	let behind = $state(false);

	function token(element: HTMLElement, name: string): string {
		return getComputedStyle(element).getPropertyValue(name).trim();
	}

	function theme(element: HTMLElement): ITheme {
		const read = (name: string) => token(element, name);
		return {
			background: read('--well'),
			foreground: read('--text'),
			cursor: read('--well'),
			cursorAccent: read('--well'),
			selectionBackground: read('--border-strong'),
			scrollbarSliderBackground: read('--border'),
			scrollbarSliderHoverBackground: read('--border-strong'),
			scrollbarSliderActiveBackground: read('--border-strong'),
			black: read('--ansi-black'),
			blue: read('--ansi-blue'),
			brightBlue: read('--ansi-bright-blue'),
			magenta: read('--ansi-magenta'),
			brightMagenta: read('--ansi-bright-magenta'),
			cyan: read('--ansi-cyan'),
			brightCyan: read('--ansi-bright-cyan'),
			brightBlack: read('--text-tertiary'),
			red: read('--danger'),
			brightRed: read('--danger'),
			green: read('--running'),
			brightGreen: read('--running'),
			yellow: read('--warning'),
			brightYellow: read('--warning'),
			white: read('--text-secondary'),
			brightWhite: read('--text')
		};
	}

	// The colours are read from the tokens, so another theme reads them again.
	$effect(() => {
		void appearance.theme;
		if (terminal && host) terminal.options.theme = theme(host);
	});

	/** The multiplier that gives rows of `row` pixels, measured the way xterm measures. */
	function lineHeight(element: HTMLElement, family: string, size: number, row: number): number {
		const probe = document.createElement('span');
		probe.textContent = 'W';
		probe.style.position = 'absolute';
		probe.style.visibility = 'hidden';
		probe.style.fontFamily = family;
		probe.style.fontSize = `${size}px`;
		probe.style.lineHeight = 'normal';
		element.append(probe);
		const natural = probe.offsetHeight;
		probe.remove();
		return natural > 0 ? (row + 0.01) / natural : 1.4;
	}

	function measure() {
		if (!terminal || !fit || !host || host.clientWidth === 0) return;
		fit.fit();
		cols = terminal.cols;
		rows = terminal.rows;
	}

	/** Runs a scroll that must arrive at once. */
	function direct(scroll: () => void) {
		if (!terminal) return;
		terminal.options.smoothScrollDuration = 0;
		scroll();
		terminal.options.smoothScrollDuration = glide;
	}

	/** Not animated: the end moves away while output arrives. */
	function toLatest() {
		direct(() => terminal?.scrollLines(terminal.buffer.active.length));
	}

	function jump(event: MouseEvent) {
		// The button goes away, so the focus moves to the output first.
		if (event.detail === 0) terminal?.focus();
		toLatest();
	}

	/** Draws with WebGL. Without it, or once it is lost, xterm's DOM renderer goes on. */
	async function accelerate(target: Terminal) {
		let webgl: WebglAddon | undefined;
		try {
			const addon = await import('@xterm/addon-webgl');
			// The page may have been left while the addon loaded.
			if (terminal !== target) return;
			webgl = new addon.WebglAddon();
			const drop = () => {
				webgl?.dispose();
				// The renderers' cells differ by a fraction of a pixel, which can change the columns.
				measure();
			};
			webgl.onContextLoss(drop);
			target.loadAddon(webgl);
			measure();
		} catch {
			// No WebGL2 here. xterm has kept its DOM renderer.
			webgl?.dispose();
		}
	}

	onMount(() => {
		const element = host!;
		let alive = true;
		let made: Terminal | undefined;
		let observer: ResizeObserver | undefined;
		let resting: ReturnType<typeof setTimeout> | undefined;

		async function start() {
			const family = token(element, '--font-mono');
			const [xterm, addon] = await Promise.all([
				import('@xterm/xterm'),
				import('@xterm/addon-fit'),
				import('@xterm/xterm/css/xterm.css'),
				// Cells are measured once, so the font has to be there first.
				document.fonts.load(`13px ${family}`).catch(() => undefined)
			]);
			if (!alive) return;

			made = new xterm.Terminal({
				disableStdin: true,
				convertEol: false,
				scrollback: SCROLLBACK,
				fontFamily: family,
				fontSize: metrics.size,
				lineHeight: lineHeight(element, family, metrics.size, metrics.row),
				theme: theme(element),
				minimumContrastRatio: 4.5,
				smoothScrollDuration: glide,
				cursorBlink: false,
				cursorInactiveStyle: 'none',
				// Links and window reports are never asked for, and never answered.
				linkHandler: null,
				allowProposedApi: false
			});

			// Returning false keeps xterm from handling, and so from swallowing, any key. Tab
			// therefore moves focus on as it does anywhere else.
			made.attachCustomKeyEventHandler((event) => {
				if (event.type !== 'keydown' || event.altKey || event.ctrlKey || event.metaKey) {
					return false;
				}
				const scroll: Record<string, () => void> = {
					ArrowUp: () => made?.scrollLines(-1),
					ArrowDown: () => made?.scrollLines(1),
					PageUp: () => made?.scrollPages(-1),
					PageDown: () => made?.scrollPages(1),
					Home: () => made?.scrollToTop(),
					End: toLatest
				};
				if (Object.hasOwn(scroll, event.key)) {
					scroll[event.key]();
					event.preventDefault();
				}
				return false;
			});

			fit = new addon.FitAddon();
			made.loadAddon(fit);
			made.open(element);
			made.textarea?.setAttribute('aria-label', label);
			made.textarea?.setAttribute('aria-readonly', 'true');

			const follow = () => {
				const { viewportY, baseY } = made!.buffer.active;
				behind = viewportY < baseY;
			};
			made.onScroll(follow);
			made.onWriteParsed(follow);

			terminal = made;
			measure();
			void accelerate(made);
			observer = new ResizeObserver(() => {
				clearTimeout(resting);
				resting = setTimeout(measure, RESIZE_MS);
			});
			observer.observe(element);
		}

		void start();

		// The drag only scrolls what xterm already scrolls by wheel and by key, so the
		// listeners sit on xterm's container instead of making it a control of its own.
		element.addEventListener('touchstart', touchStart, { passive: true });
		element.addEventListener('touchmove', touchMove, { passive: true });
		element.addEventListener('touchend', touchEnd, { passive: true });
		element.addEventListener('touchcancel', touchEnd, { passive: true });

		return () => {
			alive = false;
			element.removeEventListener('touchstart', touchStart);
			element.removeEventListener('touchmove', touchMove);
			element.removeEventListener('touchend', touchEnd);
			element.removeEventListener('touchcancel', touchEnd);
			observer?.disconnect();
			clearTimeout(resting);
			made?.dispose();
			terminal = undefined;
			fit = undefined;
		};
	});

	$effect(() => {
		if (!terminal || !host) return;
		const { size, row } = metrics;
		if (terminal.options.fontSize === size) return;
		terminal.options.fontSize = size;
		terminal.options.lineHeight = lineHeight(
			host,
			terminal.options.fontFamily ?? 'monospace',
			size,
			row
		);
		measure();
	});

	$effect(() => {
		terminal?.textarea?.setAttribute('aria-label', label);
	});

	$effect(() => {
		if (terminal) terminal.options.smoothScrollDuration = glide;
	});

	// What the terminal holds now, so new entries can be added without a redraw. `tail` is
	// true when the last row is the one that says the server is off.
	let drawn: { key: string; last?: ConsoleEntry; rows: number; tail: boolean } = {
		key: '',
		rows: 0,
		tail: false
	};

	$effect(() => {
		if (!terminal || cols === 0) return;
		const target = terminal;
		const layout = { cols, compact, trim: true };
		const key = `${cols}:${compact}:${from}:${query.trim().toLowerCase()}`;
		const entries = shown;
		const tail = offline && !query.trim();

		const next = drawn.last ? entries.lastIndexOf(drawn.last) + 1 : 0;
		// On a phone the newest line sits at the bottom, so a short log is redrawn to stay there.
		const short = compact && drawn.rows < rows;
		// A row once drawn cannot be taken away again, so losing the tail redraws too.
		if (drawn.key === key && next > 0 && !short && (tail || !drawn.tail)) {
			const added = entries.slice(next).flatMap((entry) => entryRows(entry, layout));
			const count = drawn.rows + added.length + (tail && !drawn.tail ? 1 : 0);
			if (added.length > 0 || tail !== drawn.tail) {
				if (tail) added.push(offlineRow(cols));
				// New lines take the place of the tail, which then follows them.
				const start = drawn.tail ? '\r\x1b[2K' : '\r\n';
				flows();
				target.write(start + added.join('\r\n'));
			}
			drawn = { key, last: entries.at(-1), rows: count, tail };
			return;
		}

		// Every entry is at least one row, so older entries could not be scrolled back to.
		const all = entries.slice(-SCROLLBACK).flatMap((entry) => entryRows(entry, layout));
		if (tail) all.push(offlineRow(cols));
		const lead = compact ? Math.max(0, rows - all.length) : 0;
		// The reset is written, not called: a call would overtake writes still in the queue,
		// and their lines would then appear after it.
		flows();
		target.write(FULL_RESET + HIDE_CURSOR + '\r\n'.repeat(lead) + all.join('\r\n'), () => {
			// xterm still calls this after the page was left, and cannot scroll any more then.
			if (terminal === target) toLatest();
		});
		drawn = { key, last: entries.at(-1), rows: lead + all.length, tail };
	});

	// xterm's own viewport does not follow a finger, so a drag scrolls it by whole rows, at once.
	let touchY = 0;
	let carried = 0;

	function touchStart(event: TouchEvent) {
		touchY = event.touches[0].clientY;
		carried = 0;
		if (terminal) terminal.options.smoothScrollDuration = 0;
	}

	function touchEnd() {
		if (terminal) terminal.options.smoothScrollDuration = glide;
	}

	function touchMove(event: TouchEvent) {
		if (!terminal || event.touches.length !== 1) return;
		const y = event.touches[0].clientY;
		carried += touchY - y;
		touchY = y;
		const lines = Math.trunc(carried / metrics.row);
		if (lines !== 0) {
			carried -= lines * metrics.row;
			terminal.scrollLines(lines);
		}
	}

	let spoken = $state.raw<ConsoleEntry[]>([]);
	let speaking: ReturnType<typeof setTimeout> | undefined;
	let newest: ConsoleEntry[] = [];

	$effect(() => {
		newest = shown.slice(-SPOKEN);
		speaking ??= setTimeout(() => {
			speaking = undefined;
			spoken = newest;
		}, SPOKEN_MS);
	});
	onMount(() => () => clearTimeout(speaking));
</script>

<!-- Not named "terminal": xterm puts that class on its own element. -->
<div class={['output flex min-h-0 flex-1 flex-col bg-well', compact && 'compact']}>
	{#if earlier !== undefined}
		<div class="flex justify-center border-b border-border">
			<Button variant="ghost" size="sm" class="text-xs text-text-tertiary" onclick={onEarlier}>
				{earlier ? 'Hide earlier output' : 'Show earlier output'}
			</Button>
		</div>
	{/if}
	<div class="relative min-h-0 flex-1">
		<div bind:this={host} class="absolute inset-y-3 right-0.5 left-4 touch-none md:inset-y-4"></div>
		{#if behind}
			<Button variant="secondary" size="sm" class="absolute right-4 bottom-3 z-10" onclick={jump}>
				<ArrowDownIcon aria-hidden="true" />
				Jump to latest
			</Button>
		{/if}
	</div>
	<!-- xterm hides its rows from assistive technology, so the newest lines are repeated here. -->
	<div role="log" aria-label={label} class="sr-only">
		{#each spoken as entry (entry)}
			<p>{entryText(entry)}</p>
		{/each}
		{#if offline && !query.trim()}
			<p>{OFFLINE_TEXT}</p>
		{/if}
	</div>
</div>

<style>
	.output:has(:global(textarea:focus-visible)) {
		outline: 2px solid var(--accent);
		outline-offset: -2px;
	}

	/* Rows are whole, so some height is left over. On phones it goes above the output, which
	   keeps the newest line next to the command line. */
	.output.compact :global(.xterm) {
		position: absolute;
		inset: auto 0 0;
	}
</style>
