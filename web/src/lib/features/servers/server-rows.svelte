<!-- The phone layout: one tappable row per server, edge to edge. -->
<script lang="ts">
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { cpuShare, gigabytesUsed, percent } from './helpers.js';
	import type { ServerSummary } from './types.js';

	interface Props {
		servers: ServerSummary[];
		serverHref: (server: ServerSummary) => string;
		loading?: boolean;
		/** The list follows the page heading directly, so its first rule replaces the heading's. */
		flush?: boolean;
	}

	let { servers, serverHref, loading = false, flush = false }: Props = $props();

	const placeholders = [0, 1, 2, 3, 4, 5];

	function reading(server: ServerSummary): string | null {
		if (server.cpuPercent === null || server.memoryBytes === null) return server.problem ?? null;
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
			<li class="border-t border-border">
				<a
					href={serverHref(server)}
					class="flex min-h-[76px] items-center gap-3 px-4 -outline-offset-2 active:bg-raised"
				>
					<ElementTile symbol={server.symbol} size={40} />
					<span class="flex min-w-0 flex-1 flex-col gap-0.5">
						<span class="truncate text-[15px] leading-5 font-medium">{server.name}</span>
						<span class="truncate text-[13px] leading-5 text-text-secondary">
							{server.template}
						</span>
					</span>
					<span class="flex flex-none flex-col items-end gap-0.5">
						<StatusPill state={server.state} />
						<span class="font-mono text-xs text-text-secondary">
							{#if reading(server)}
								{reading(server)}
							{:else}
								<span aria-hidden="true">–</span><span class="sr-only">No reading</span>
							{/if}
						</span>
					</span>
				</a>
			</li>
		{/each}
	{/if}
</ul>
