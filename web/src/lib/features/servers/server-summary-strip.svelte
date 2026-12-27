<script lang="ts">
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { attentionReason, cores, gigabytes, gigabytesUsed, needsAttention } from './helpers.js';
	import type { FleetUsage, ServerSummary } from './types.js';

	interface Props {
		servers: ServerSummary[];
		/** Undefined shows the totals as having no reading. Null leaves them out. */
		fleet?: FleetUsage | null;
		loading?: boolean;
	}

	let { servers, fleet, loading = false }: Props = $props();

	const running = $derived(servers.filter((server) => server.state === 'running').length);
	const troubled = $derived(servers.filter(needsAttention));

	const attentionNote = $derived.by(() => {
		if (troubled.length === 0) return 'nothing to fix';
		if (troubled.length > 1) return 'servers';
		return `${troubled[0].name} ${attentionReason(troubled[0].state)}`;
	});

	// The totals come from the nodes, which only an admin can read.
	const totals = $derived(
		fleet === null
			? []
			: [
					{
						label: 'CPU',
						value: fleet ? cores(fleet.cpuCoresUsed) : '–',
						note: fleet
							? `of ${fleet.cpuCores} ${fleet.cpuCores === 1 ? 'core' : 'cores'}`
							: 'no reading'
					},
					{
						label: 'Memory',
						value: fleet ? `${gigabytesUsed(fleet.memoryUsedBytes)} GB` : '–',
						note: fleet ? `of ${gigabytes(fleet.memoryBytes)} GB` : 'no reading'
					}
				]
	);

	const figures = $derived([
		{
			label: 'Running',
			value: String(running),
			note: `of ${servers.length} ${servers.length === 1 ? 'server' : 'servers'}`
		},
		...totals,
		{ label: 'Needs attention', value: String(troubled.length), note: attentionNote }
	]);
</script>

<dl
	class="grid grid-cols-[repeat(auto-fit,minmax(min(170px,100%),1fr))] gap-px overflow-hidden rounded-lg border border-border bg-border"
	aria-busy={loading}
>
	{#each figures as figure (figure.label)}
		<div class="flex flex-col gap-1.5 bg-surface px-4 py-3.5">
			<dt class="text-xs leading-4 text-text-secondary">{figure.label}</dt>
			<dd class="flex min-w-0 items-baseline gap-1.5">
				{#if loading}
					<Skeleton class="h-6 w-24" />
				{:else}
					<span class="font-mono text-lg leading-6 font-medium">{figure.value}</span>
					<span class="truncate text-xs text-text-tertiary">{figure.note}</span>
				{/if}
			</dd>
		</div>
	{/each}
</dl>
