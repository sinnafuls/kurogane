<!--
	Live readings. Wide screens show five tiles with graphs; phones show CPU, memory and disk
	as figures only. Without `stats` it shows the same tiles still loading.
-->
<script lang="ts">
	import Meter from '#lib/components/app/meter.svelte';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import LiveGraph from '#lib/features/charts/live-graph.svelte';
	import type { ConsoleStats } from './types.js';
	import {
		bytesLimit,
		bytesPerSecond,
		bytesUsed,
		coreCount,
		startedText,
		uptime
	} from './units.js';

	interface Props {
		stats?: ConsoleStats;
		/** The phone layout. */
		compact: boolean;
	}

	let { stats, compact }: Props = $props();

	let now = $state(Date.now());
	$effect(() => {
		const timer = setInterval(() => (now = Date.now()), 30_000);
		return () => clearInterval(timer);
	});

	// With a limit, CPU reads as a share of the limit, so it never passes 100%.
	const cpu = $derived.by(() => {
		if (!stats || stats.cpuPercent === null) return null;
		const limited = stats.cpuLimitPercent > 0;
		const share = limited ? (stats.cpuPercent / stats.cpuLimitPercent) * 100 : stats.cpuPercent;
		return `${compact ? Math.round(share) : share.toFixed(1)}%`;
	});

	const tile =
		'flex min-w-0 flex-col gap-0.5 px-3 py-2.5 md:min-w-[170px] md:flex-1 md:basis-[170px] md:gap-1.5 md:bg-surface md:px-4 md:py-3.5';
	const divided = 'max-md:border-r max-md:border-border';
	const wideOnly = 'max-md:hidden';
	const label = 'text-xs text-text-secondary';
	const figure = 'font-mono text-[15px] whitespace-nowrap md:text-lg md:leading-6 md:font-medium';
	const hint = 'truncate text-xs text-text-tertiary max-md:hidden';
</script>

{#snippet reading(text: string | null)}
	{#if text === null}
		<span class={figure}>
			<span aria-hidden="true">–</span><span class="sr-only">No reading</span>
		</span>
	{:else}
		<span class={figure}>{text}</span>
	{/if}
{/snippet}

{#snippet graph(values: (number | null)[], max: number | undefined, name: string)}
	{#if !compact}
		{#if values.length > 1}
			<LiveGraph {values} {max} label={name} />
		{:else}
			<div class="h-[30px]"></div>
		{/if}
	{/if}
{/snippet}

<div
	class="flex border-b border-border max-md:[&>*]:flex-1 md:flex-wrap md:gap-px md:overflow-hidden md:rounded-lg md:border md:bg-border"
>
	{#if stats}
		<div class={[tile, divided]}>
			<span class={label}>CPU</span>
			<span class="flex items-baseline gap-1.5">
				{@render reading(cpu)}
				<span class={hint}>
					{stats.cpuLimitPercent > 0 ? `of ${coreCount(stats.cpuLimitPercent)}` : 'no limit'}
				</span>
			</span>
			{@render graph(
				stats.cpuHistory,
				stats.cpuLimitPercent > 0 ? stats.cpuLimitPercent : undefined,
				'CPU over the last minutes'
			)}
		</div>
		<div class={[tile, divided]}>
			<span class={label}>Memory</span>
			<span class="flex items-baseline gap-1.5">
				{@render reading(stats.memoryBytes === null ? null : bytesUsed(stats.memoryBytes))}
				<span class={hint}>of {bytesLimit(stats.memoryLimitBytes)}</span>
			</span>
			{@render graph(stats.memoryHistory, stats.memoryLimitBytes, 'Memory over the last minutes')}
		</div>
		<div class={[tile, wideOnly]}>
			<span class={label}>Network</span>
			<span class="flex items-baseline gap-1.5">
				{@render reading(
					stats.networkBytesPerSecond === null ? null : bytesPerSecond(stats.networkBytesPerSecond)
				)}
				<span class={hint}>in and out</span>
			</span>
			{@render graph(stats.networkHistory, undefined, 'Network over the last minutes')}
		</div>
		<div class={tile}>
			<span class={label}>Disk</span>
			<span class="flex items-baseline gap-1.5">
				{@render reading(stats.diskBytes === null ? null : bytesUsed(stats.diskBytes))}
				<span class={hint}>of {bytesLimit(stats.diskLimitBytes)}</span>
			</span>
			<div class="pt-3.5 max-md:hidden">
				<Meter value={stats.diskBytes ?? 0} max={stats.diskLimitBytes} label="Disk used" />
			</div>
		</div>
		<div class={[tile, wideOnly]}>
			<span class={label}>Uptime</span>
			<span class="flex items-baseline gap-1.5">
				{@render reading(stats.startedAt === null ? null : uptime(now - stats.startedAt))}
				<span class={hint}>
					{stats.startedAt === null ? 'not running' : `since ${startedText(stats.startedAt)}`}
				</span>
			</span>
		</div>
	{:else}
		{#each ['CPU', 'Memory', 'Network', 'Disk', 'Uptime'] as name, index (name)}
			<div
				class={[
					tile,
					(index === 2 || index === 4) && wideOnly,
					index < 2 && divided,
					'md:min-h-[110px]'
				]}
			>
				<span class={label}>{name}</span>
				<Skeleton class="my-0.5 h-4 w-14 md:my-0 md:h-6 md:w-24" />
			</div>
		{/each}
	{/if}
</div>
