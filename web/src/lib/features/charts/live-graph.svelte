<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import type uPlot from 'uplot';

	interface Props {
		/** Oldest first. A null is a gap in the line. */
		values: (number | null)[];
		/** Top of the scale. Without it the scale follows the highest value. */
		max?: number;
		/** The text alternative, such as "CPU over the last minute". */
		label: string;
		tone?: 'copper' | 'text' | 'warning';
		height?: number;
	}

	let { values, max, label, tone = 'copper', height = 30 }: Props = $props();

	const tokens = { copper: '--accent', text: '--text', warning: '--warning' } as const;

	let target: HTMLDivElement | undefined = $state();
	let lib: typeof uPlot | undefined = $state.raw();
	let plot: uPlot | undefined = $state.raw();

	function toData(points: (number | null)[]): uPlot.AlignedData {
		return [points.map((_, index) => index), points];
	}

	/** The token as the canvas understands it, so the fill can fade it out. */
	function readColour(element: HTMLElement, token: string): { line: string; fade?: string } {
		const value = getComputedStyle(element).getPropertyValue(token).trim();
		const context = document.createElement('canvas').getContext('2d');
		if (!context || !value) return { line: value || 'currentColor' };
		context.fillStyle = value;
		const line = context.fillStyle;
		return /^#[0-9a-f]{6}$/i.test(line) ? { line, fade: line } : { line };
	}

	onMount(() => {
		let alive = true;
		void Promise.all([import('uplot'), import('uplot/dist/uPlot.min.css')]).then(([module]) => {
			if (alive) lib = module.default;
		});
		return () => {
			alive = false;
		};
	});

	$effect(() => {
		if (!lib || !target) return;
		const element = target;
		const top = max;
		const size = height;
		const colour = readColour(element, tokens[tone]);

		const made = new lib(
			{
				width: Math.max(1, element.clientWidth),
				height: size,
				// Room for half the line width, so a value at the top of the scale is not clipped.
				padding: [1, 0, 0, 0],
				cursor: { show: false },
				legend: { show: false },
				select: { show: false, left: 0, top: 0, width: 0, height: 0 },
				axes: [{ show: false }, { show: false }],
				scales: {
					x: { time: false },
					y: {
						range: (_plot, _low, high) => [0, top ?? (high > 0 ? high * 1.15 : 1)]
					}
				},
				series: [
					{},
					{
						stroke: colour.line,
						width: 1.5,
						points: { show: false },
						paths: lib.paths.spline?.(),
						fill: (self) => {
							if (!colour.fade) return 'transparent';
							const { top: y, height: h } = self.bbox;
							const gradient = self.ctx.createLinearGradient(0, y, 0, y + h);
							gradient.addColorStop(0, `${colour.fade}38`);
							gradient.addColorStop(1, `${colour.fade}00`);
							return gradient;
						}
					}
				]
			},
			untrack(() => toData(values)),
			element
		);
		plot = made;

		const observer = new ResizeObserver(([entry]) => {
			const width = Math.round(entry.contentRect.width);
			if (width > 0 && width !== made.width) made.setSize({ width, height: size });
		});
		observer.observe(element);

		return () => {
			observer.disconnect();
			made.destroy();
			plot = undefined;
		};
	});

	$effect(() => {
		plot?.setData(toData(values));
	});
</script>

<!-- The plot is absolutely placed so its canvas never stops the container from shrinking. -->
<div role="img" aria-label={label} class="relative w-full" style:height="{height}px">
	<div bind:this={target} class="absolute inset-0 overflow-hidden"></div>
</div>
