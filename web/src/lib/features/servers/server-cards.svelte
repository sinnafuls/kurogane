<script lang="ts">
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import Meter from '#lib/components/app/meter.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import LiveGraph from '#lib/features/charts/live-graph.svelte';
	import { cpuScale, cpuShare, gigabytes, gigabytesUsed, percent } from './helpers.js';
	import ServerActions from './server-actions.svelte';
	import ServerMarks from './server-marks.svelte';
	import ServerPick from './server-pick.svelte';
	import type { PowerAction, Selection, ServerSummary } from './types.js';

	interface Props {
		servers: ServerSummary[];
		serverHref: (server: ServerSummary) => string;
		onPower?: (server: ServerSummary, action: PowerAction) => void;
		loading?: boolean;
		/** With it, each server has a box that selects it. */
		selection?: Selection;
	}

	let { servers, serverHref, onPower, loading = false, selection }: Props = $props();

	const placeholders = [0, 1, 2, 3, 4, 5];
</script>

<ul class="grid grid-cols-[repeat(auto-fill,minmax(300px,1fr))] gap-3" aria-busy={loading}>
	{#if loading}
		{#each placeholders as card (card)}
			<li class="flex h-[190px] flex-col gap-4 rounded-lg border border-border bg-surface p-4">
				<span class="flex items-center gap-3">
					<Skeleton class="size-9 rounded-lg" />
					<span class="flex flex-col gap-1.5">
						<Skeleton class="h-3.5 w-28" />
						<Skeleton class="h-3 w-20" />
					</span>
				</span>
				<Skeleton class="h-3.5 w-36" />
				<Skeleton class="h-11 w-full" />
			</li>
		{/each}
	{:else}
		{#each servers as server (server.id)}
			<li class="flex flex-col gap-4 rounded-lg border border-border bg-surface p-4">
				<div class="flex items-start gap-3">
					{#if selection}
						<span class="flex h-9 items-center"><ServerPick {server} {selection} /></span>
					{/if}
					<a href={serverHref(server)} class="flex min-w-0 flex-1 items-center gap-3 rounded-md">
						<ElementTile symbol={server.symbol} size={36} />
						<span class="flex min-w-0 flex-col">
							<span class="truncate font-medium">{server.name}</span>
							<span class="truncate text-xs leading-4 text-text-secondary">{server.template}</span>
						</span>
					</a>
					<StatusPill state={server.state} />
				</div>
				<ServerMarks {server} />

				<dl class="grid grid-cols-2 gap-x-4 gap-y-1.5">
					<dt class="text-xs text-text-secondary">CPU</dt>
					<dt class="col-start-2 row-start-1 text-xs text-text-secondary">Memory</dt>
					<dd class="flex h-[26px] min-w-0 items-center gap-3">
						{#if server.cpuPercent !== null}
							<span class="w-[34px] flex-none font-mono text-[13px]">
								{percent(cpuShare(server.cpuPercent, server.cpuLimitPercent))}
							</span>
							<span class="min-w-0 flex-1">
								<LiveGraph
									values={server.cpuHistory}
									max={cpuScale(server.cpuLimitPercent)}
									label="CPU of {server.name} over the last minutes"
									height={26}
								/>
							</span>
						{:else if server.problem}
							<span class="truncate text-[13px] text-danger">{server.problem}</span>
						{:else}
							<span class="font-mono text-[13px] text-text-secondary" aria-hidden="true">–</span>
							<span class="sr-only">No reading</span>
						{/if}
					</dd>
					<dd class="flex min-w-0 flex-col justify-center gap-1.5">
						<span class="font-mono text-[13px]">
							{#if server.memoryBytes !== null}
								{gigabytesUsed(server.memoryBytes)}
							{:else}
								<span aria-hidden="true">–</span><span class="sr-only">No reading</span>
							{/if}
							<span class="text-text-tertiary">/ {gigabytes(server.memoryLimitBytes)} GB</span>
						</span>
						<Meter
							value={server.memoryBytes ?? 0}
							max={server.memoryLimitBytes}
							label="Memory used by {server.name}"
						/>
					</dd>
				</dl>

				<div
					class="-mb-1 flex items-center justify-between gap-3 border-t border-border-subtle pt-3"
				>
					<span class="flex min-w-0 flex-col font-mono text-xs text-text-secondary">
						<span class="truncate" data-private>{server.address}</span>
						<span class="truncate text-text-tertiary">{server.node}</span>
					</span>
					<ServerActions {server} href={serverHref(server)} {onPower} />
				</div>
			</li>
		{/each}
	{/if}
</ul>
