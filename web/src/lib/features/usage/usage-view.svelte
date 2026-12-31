<!-- What a server used over a day, a week or 90 days. It asks the panel through `api`. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { watching } from '#lib/api/accounts.js';
	import type { History, HistoryApi, HistoryMark, HistoryRange } from '#lib/api/history.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import HistoryChart, { type Mark, type Point } from '#lib/features/charts/history-chart.svelte';
	import MarkShape from '#lib/features/charts/mark-shape.svelte';
	import { bytesLimit, bytesPerSecond, bytesUsed } from '#lib/features/console/units.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	interface Props {
		api: HistoryApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	const hour = 3_600_000;
	const lengths: Record<HistoryRange, number> = {
		day: 24 * hour,
		week: 7 * 24 * hour,
		quarter: 90 * 24 * hour
	};
	const ranges = [
		{ value: 'day', label: 'Day' },
		{ value: 'week', label: 'Week' },
		{ value: 'quarter', label: '90 days' }
	] as const;

	let range = $state<HistoryRange>('day');
	/** The answer and the range and time it is for. */
	let shown = $state.raw<{ history: History; range: HistoryRange; to: number }>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	let poller: Poller | undefined;

	async function load(signal?: AbortSignal) {
		const asked = range;
		const result = await api.history(asked, signal);
		if (signal?.aborted) return;
		if (result.ok) {
			shown = { history: result.data, range: asked, to: Date.now() };
			failure = undefined;
			stale = '';
		} else if (shown?.range === asked) stale = result.message;
		else failure = result;
	}

	onMount(() => {
		poller = pollWhileVisible(load, 60_000);
		return () => poller?.stop();
	});

	function again() {
		failure = undefined;
		stale = '';
		poller?.now();
	}

	const current = $derived(shown?.range === range ? shown : undefined);

	const clock = new Intl.DateTimeFormat(undefined, {
		weekday: 'short',
		hour: '2-digit',
		minute: '2-digit',
		hourCycle: 'h23'
	});
	const dated = new Intl.DateTimeFormat(undefined, {
		month: 'short',
		day: 'numeric',
		hour: '2-digit',
		minute: '2-digit',
		hourCycle: 'h23'
	});
	const time = (at: number) => (range === 'day' ? clock : dated).format(at);

	const names: Record<HistoryMark['kind'], string> = {
		started: 'Started',
		stopped: 'Stopped',
		crashed: 'Crashed'
	};
	function describe(mark: HistoryMark): string {
		if (mark.kind !== 'crashed') return names[mark.kind];
		if (mark.out_of_memory) return 'Crashed, out of memory';
		return mark.exit_code === null ? 'Crashed' : `Crashed with exit code ${mark.exit_code}`;
	}
	const marks = $derived<Mark[]>(
		(current?.history.marks ?? []).map((mark) => ({
			at: Date.parse(mark.at),
			kind: mark.kind,
			text: describe(mark)
		}))
	);

	const charts = $derived.by(() => {
		const samples = current?.history.samples ?? [];
		type Sample = (typeof samples)[number];
		const points = (of: (sample: Sample) => Omit<Point, 'at'>): Point[] =>
			samples.map((sample) => ({ at: Date.parse(sample.at), ...of(sample) }));
		const { cpu_percent, memory_bytes, disk_bytes } = server.limits;
		return [
			{
				title: 'CPU',
				points: points((s) => ({ value: s.cpu_percent, high: s.cpu_max })),
				limit: cpu_percent,
				format: (value: number) => `${Math.round(value)}%`
			},
			{
				title: 'Memory',
				points: points((s) => ({ value: s.memory_bytes, high: s.memory_max })),
				limit: memory_bytes,
				format: bytesUsed
			},
			{
				title: 'Network',
				points: points((s) => ({ value: s.network_bytes_per_second })),
				limit: undefined,
				format: bytesPerSecond
			},
			{
				title: 'Disk',
				points: points((s) => ({ value: s.disk_bytes })),
				limit: disk_bytes,
				format: (value: number) => (value === disk_bytes ? bytesLimit(value) : bytesUsed(value))
			}
		];
	});
</script>

{#snippet actions()}
	<Segments label="Time shown" options={ranges} bind:value={range} onChange={again} />
{/snippet}

<PageHeader
	title="Usage"
	description="Averages, with the highest reading behind them. CPU is in percent of one core."
	{actions}
	level={2}
/>

{#if stale}
	<p class="text-[13px] text-warning" role="status">Could not refresh. {stale}</p>
{/if}

<LoadState what="history" {failure} loading={!current} onRetry={again}>
	{#if current && current.history.samples.length === 0}
		<p class="text-[13px] text-text-secondary">
			There are no readings for this time yet. They are kept while the server runs.
		</p>
	{/if}
	<ul class="flex flex-wrap gap-x-4 gap-y-1 text-xs text-text-secondary" aria-hidden="true">
		{#each ['started', 'stopped', 'crashed'] as const as kind (kind)}
			<li class="flex items-center gap-1.5"><MarkShape {kind} />{names[kind]}</li>
		{/each}
	</ul>
	<div class="grid min-w-0 gap-4 xl:grid-cols-2">
		{#each charts as chart (chart.title)}
			<HistoryChart
				{...chart}
				{marks}
				{time}
				from={(current?.to ?? 0) - lengths[range]}
				to={current?.to ?? 0}
				step={(current?.history.step_seconds ?? 60) * 1000}
			/>
		{/each}
	</div>
	<ul class="sr-only" aria-label="Starts, stops and crashes">
		{#each marks as mark, i (i)}
			<li>{time(mark.at)}: {mark.text}</li>
		{:else}
			<li>None in this time</li>
		{/each}
	</ul>
</LoadState>
