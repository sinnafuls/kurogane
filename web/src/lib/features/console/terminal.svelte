<!--
	Server output in xterm, loaded on demand. It shows output only: nothing typed here goes
	anywhere, Tab moves on, and the arrow and page keys scroll. Rows are wrapped by
	format.ts for the current width, so a resize redraws them.
-->
<script lang="ts">
	import { appearance } from '#lib/appearance.svelte.js';
	import type { FitAddon } from '@xterm/addon-fit';
	import type { ITheme, Terminal } from '@xterm/xterm';
	import { onMount } from 'svelte';
	import { entryMatches, entryRows, entryText, FULL_RESET, HIDE_CURSOR } from './format.js';
	import type { ConsoleEntry } from './types.js';

	interface Props {
		entries: ConsoleEntry[];
		/** The accessible name, such as "Live output". */
		label: string;
		/** The phone layout: smaller text, no level column, newest lines at the bottom. */
		compact: boolean;
		/** Shows only the lines that contain this text. */
		query?: string;
	}

	let { entries, label, compact, query = '' }: Props = $props();

	const shown = $derived(
		query.trim() ? entries.filter((entry) => entryMatches(entry, query)) : entries
	);

	const SCROLLBACK = 5000;
	/** How many of the newest entries a screen reader is given. */
	const SPOKEN = 40;

	const metrics = $derived(compact ? { size: 12, row: 22 } : { size: 13, row: 22 });

	let host: HTMLDivElement | undefined = $state();
	let terminal: Terminal | undefined = $state.raw();
	let fit: FitAddon | undefined;
	let cols = $state(0);
	let rows = $state(0);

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

	onMount(() => {
		const element = host!;
		let alive = true;
		let made: Terminal | undefined;
		let observer: ResizeObserver | undefined;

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
					End: () => made?.scrollToBottom()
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

			terminal = made;
			measure();
			observer = new ResizeObserver(measure);
			observer.observe(element);
		}

		void start();

		// The drag only scrolls what xterm already scrolls by wheel and by key, so the
		// listeners sit on xterm's container instead of making it a control of its own.
		element.addEventListener('touchstart', touchStart, { passive: true });
		element.addEventListener('touchmove', touchMove, { passive: true });

		return () => {
			alive = false;
			element.removeEventListener('touchstart', touchStart);
			element.removeEventListener('touchmove', touchMove);
			observer?.disconnect();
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

	// What the terminal holds now, so new entries can be added without a redraw.
	let drawn: { key: string; last?: ConsoleEntry; rows: number } = { key: '', rows: 0 };

	$effect(() => {
		if (!terminal || cols === 0) return;
		const target = terminal;
		const layout = { cols, compact };
		const key = `${cols}:${compact}:${query.trim().toLowerCase()}`;
		const entries = shown;

		const from = drawn.last ? entries.lastIndexOf(drawn.last) + 1 : 0;
		// On a phone the newest line sits at the bottom, so a short log is redrawn to stay there.
		const short = compact && drawn.rows < rows;
		if (drawn.key === key && from > 0 && !short) {
			const added = entries.slice(from).flatMap((entry) => entryRows(entry, layout));
			if (added.length > 0) target.write(`\r\n${added.join('\r\n')}`);
			drawn = { key, last: entries.at(-1), rows: drawn.rows + added.length };
			return;
		}

		// Every entry is at least one row, so older entries could not be scrolled back to.
		const all = entries.slice(-SCROLLBACK).flatMap((entry) => entryRows(entry, layout));
		const lead = compact ? Math.max(0, rows - all.length) : 0;
		// The reset is written, not called: a call would overtake writes still in the queue,
		// and their lines would then appear after it.
		target.write(FULL_RESET + HIDE_CURSOR + '\r\n'.repeat(lead) + all.join('\r\n'), () => {
			// xterm still calls this after the page was left, and cannot scroll any more then.
			if (terminal === target) target.scrollToBottom();
		});
		drawn = { key, last: entries.at(-1), rows: lead + all.length };
	});

	// xterm's own viewport does not follow a finger, so a drag scrolls it by whole rows.
	let touchY = 0;
	let carried = 0;

	function touchStart(event: TouchEvent) {
		touchY = event.touches[0].clientY;
		carried = 0;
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

	const spoken = $derived(shown.slice(-SPOKEN));
</script>

<!-- Not named "terminal": xterm puts that class on its own element. -->
<div class={['output relative min-h-0 flex-1 bg-well', compact && 'compact']}>
	<div bind:this={host} class="absolute inset-y-3 right-0.5 left-4 touch-none md:inset-y-4"></div>
	<!-- xterm hides its rows from assistive technology, so the newest lines are repeated here. -->
	<div role="log" aria-label={label} class="sr-only">
		{#each spoken as entry (entry)}
			<p>{entryText(entry)}</p>
		{/each}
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
