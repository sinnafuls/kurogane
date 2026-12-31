<!--
	A value over days: the average as a line, the highest reading faintly behind it, the limit
	as a dashed line and the starts, stops and crashes as marks. A time without a reading stays
	a gap. The value under the pointer, or under the arrow keys, is said above the plot.
-->
<script lang="ts" module>
	import type { HistoryMark } from '#lib/api/history.js';

	export interface Point {
		at: number;
		value: number;
		high?: number;
	}

	export interface Mark {
		at: number;
		kind: HistoryMark['kind'];
		text: string;
	}
</script>

<script lang="ts">
	import MarkShape from './mark-shape.svelte';

	interface Props {
		title: string;
		/** Oldest first. */
		points: Point[];
		marks: Mark[];
		limit?: number;
		from: number;
		to: number;
		/** The milliseconds that one point stands for. */
		step: number;
		format: (value: number) => string;
		time: (at: number) => string;
	}

	let { title, points, marks, limit, from, to, step, format, time }: Props = $props();

	const x = (at: number) => Math.min(100, Math.max(0, ((at - from) / (to - from)) * 100));
	const top = $derived(
		points.reduce((most, point) => Math.max(most, point.high ?? point.value), limit ?? 0) * 1.08 ||
			1
	);
	const y = (value: number) => 100 - (value / top) * 100;

	function path(of: (point: Point) => number): string {
		let before = -Infinity;
		let drawn = '';
		for (const point of points) {
			const at = `${x(point.at).toFixed(3)} ${y(of(point)).toFixed(2)}`;
			// `h0` so that a reading with gaps on both sides shows as a dot.
			drawn += point.at - before > step * 1.5 ? `M${at}h0` : `L${at}`;
			before = point.at;
		}
		return drawn;
	}

	const line = $derived(path((point) => point.value));
	const highs = $derived(points.some((p) => p.high !== undefined));
	const high = $derived(highs ? path((point) => point.high ?? point.value) : '');

	/** The chosen point, by its time, so that a newer answer does not move it. */
	let chosen = $state<number>();
	const index = $derived.by(() => {
		const found = chosen === undefined ? -1 : points.findIndex((p) => p.at === chosen);
		return found < 0 ? points.length - 1 : found;
	});
	const point = $derived(points[index]);

	const said = $derived.by(() => {
		if (!point) return 'No readings';
		const parts = [`${time(point.at)}: ${format(point.value)}`];
		if (point.high !== undefined) parts.push(`highest ${format(point.high)}`);
		for (const mark of marks) {
			if (mark.at >= point.at && mark.at < point.at + step) parts.push(mark.text);
		}
		return parts.join(', ');
	});

	function choose(next: number) {
		chosen = points[Math.min(points.length - 1, Math.max(0, next))]?.at;
	}

	function point_at(event: PointerEvent & { currentTarget: HTMLElement }) {
		const box = event.currentTarget.getBoundingClientRect();
		const at = from + ((event.clientX - box.left) / box.width) * (to - from);
		let nearest = 0;
		points.forEach((candidate, i) => {
			if (Math.abs(candidate.at - at) < Math.abs(points[nearest].at - at)) nearest = i;
		});
		choose(nearest);
	}

	function key(event: KeyboardEvent) {
		const jump = Math.max(1, Math.round(points.length / 20));
		const moves: Record<string, number> = {
			ArrowLeft: index - 1,
			ArrowDown: index - 1,
			ArrowRight: index + 1,
			ArrowUp: index + 1,
			PageDown: index - jump,
			PageUp: index + jump,
			Home: 0,
			End: points.length - 1
		};
		if (!(event.key in moves)) return;
		event.preventDefault();
		choose(moves[event.key]);
	}
</script>

<section
	class="flex min-w-0 flex-col gap-2 rounded-lg border border-border bg-surface p-4"
	aria-label={title}
>
	<div class="flex flex-wrap items-baseline justify-between gap-x-4">
		<h3 class="text-sm font-medium">{title}</h3>
		{#if limit !== undefined}
			<span class="text-xs text-text-tertiary">Limit {format(limit)}</span>
		{/if}
	</div>
	<p class="min-h-10 text-[13px] text-text-secondary tabular-nums sm:min-h-5" aria-hidden="true">
		{said}
	</p>
	<div
		role="slider"
		tabindex="0"
		aria-label="{title} over time"
		aria-valuemin={0}
		aria-valuemax={Math.max(0, points.length - 1)}
		aria-valuenow={Math.max(0, index)}
		aria-valuetext={said}
		class="relative h-36 touch-pan-y rounded-sm select-none"
		onpointerdown={point_at}
		onpointermove={point_at}
		onpointerleave={(event) => {
			if (event.pointerType === 'mouse') chosen = undefined;
		}}
		onkeydown={key}
	>
		<svg
			viewBox="0 0 100 100"
			preserveAspectRatio="none"
			class="absolute inset-0 size-full overflow-visible"
			aria-hidden="true"
		>
			<path d="M0 100H100" class="stroke-border" vector-effect="non-scaling-stroke" fill="none" />
			{#if limit !== undefined}
				<path
					data-line="limit"
					d="M0 {y(limit)}H100"
					class="stroke-warning"
					stroke-dasharray="6 4"
					vector-effect="non-scaling-stroke"
					fill="none"
				/>
			{/if}
			{#each marks as mark, i (i)}
				<path
					d="M{x(mark.at)} 0V100"
					class={mark.kind === 'crashed' ? 'stroke-danger' : 'stroke-border-strong'}
					vector-effect="non-scaling-stroke"
					fill="none"
				/>
			{/each}
			{#if high}
				<path
					data-line="highest"
					d={high}
					class="stroke-copper opacity-35"
					stroke-width="1.5"
					stroke-linecap="round"
					stroke-linejoin="round"
					vector-effect="non-scaling-stroke"
					fill="none"
				/>
			{/if}
			<path
				data-line="average"
				d={line}
				class="stroke-copper"
				stroke-width="1.5"
				stroke-linecap="round"
				stroke-linejoin="round"
				vector-effect="non-scaling-stroke"
				fill="none"
			/>
			{#if chosen !== undefined && point}
				<path
					d="M{x(point.at)} 0V100"
					class="stroke-text-secondary"
					vector-effect="non-scaling-stroke"
					fill="none"
				/>
			{/if}
		</svg>
		{#each marks as mark, i (i)}
			<span
				class="pointer-events-none absolute -top-1 flex -translate-x-1/2"
				style:left="{x(mark.at)}%"
				data-mark={mark.kind}
				aria-hidden="true"
			>
				<MarkShape kind={mark.kind} />
			</span>
		{/each}
	</div>
	<div class="flex justify-between text-xs text-text-tertiary tabular-nums" aria-hidden="true">
		<span>{time(from)}</span><span>{time(to)}</span>
	</div>
</section>
