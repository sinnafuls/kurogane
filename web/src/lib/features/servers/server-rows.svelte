<!-- The phone layout: one tappable row per server, edge to edge. -->
<script lang="ts">
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { cpuShare, gigabytesUsed, percent } from './helpers.js';
	import ServerMarks from './server-marks.svelte';
	import ServerPick from './server-pick.svelte';
	import type { Selection, ServerSummary } from './types.js';

	interface Props {
		servers: ServerSummary[];
		serverHref: (server: ServerSummary) => string;
		loading?: boolean;
		/** With it, each server has a box that selects it. */
		selection?: Selection;
		/** The list follows the page heading directly, so its first rule replaces the heading's. */
		flush?: boolean;
	}

	let { servers, serverHref, loading = false, selection, flush = false }: Props = $props();

	const placeholders = [0, 1, 2, 3, 4, 5];

	/** CPU and memory, when the server has readings. */
	function reading(server: ServerSummary): string | null {
		if (server.cpuPercent === null || server.memoryBytes === null) return null;
		const cpu = percent(cpuShare(server.cpuPercent, server.cpuLimitPercent));
		return `${cpu}, ${gigabytesUsed(server.memoryBytes)} GB`;
	}
</script>

<!-- 21 px is the page's 20 px gap plus the heading's rule, which the first row's rule covers. -->
<ul class={['-mx-4 flex flex-col', flush && '-mt-[21px]']} aria-busy={loading}>
	{#if loading}
		{#each placeholders as row (row)}
			<li class="flex min-h-[76px] items-center gap-3 border-t border-border px-4">
				<Skeleton class="size-10 rounded-lg" />
				<span class="flex flex-1 flex-col gap-2">
					<Skeleton class="h-4 w-32" />
					<Skeleton class="h-3 w-24" />
				</span>
				<Skeleton class="h-6 w-20 rounded-full" />
			</li>
		{/each}
	{:else}
		{#each servers as server (server.id)}
			<li class={['flex items-center border-t border-border', selection && 'pl-2']}>
				{#if selection}
					<ServerPick {server} {selection} />
				{/if}
				<a
					href={serverHref(server)}
					class={[
						'flex min-h-[76px] min-w-0 flex-1 items-center gap-3 px-4 -outline-offset-2 active:bg-raised',
						selection && 'pl-1'
					]}
				>
					<ElementTile symbol={server.symbol} size={40} />
					<span class="flex min-w-0 flex-1 flex-col gap-0.5">
						<span class="truncate text-[15px] leading-5 font-medium">{server.name}</span>
						<span class="truncate text-[13px] leading-5 text-text-secondary">
							{server.template}
						</span>
						<ServerMarks {server} />
					</span>
					<!--
						The width is capped so that a long problem cannot take the name's room. It wraps
						onto a second line and is cut after that; the console the row leads to has it whole.
					-->
					<span class="flex max-w-38 flex-none flex-col items-end gap-0.5 py-2">
						<StatusPill state={server.state} />
						{#if reading(server)}
							<span class="font-mono text-xs text-text-secondary">{reading(server)}</span>
						{:else if server.problem}
							<span
								class="line-clamp-2 text-right font-mono text-xs wrap-anywhere text-text-secondary"
							>
								{server.problem}
							</span>
						{:else}
							<span class="font-mono text-xs text-text-secondary">
								<span aria-hidden="true">–</span><span class="sr-only">No reading</span>
							</span>
						{/if}
					</span>
				</a>
			</li>
		{/each}
	{/if}
</ul>
