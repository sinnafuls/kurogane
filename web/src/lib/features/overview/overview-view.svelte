<!--
	The admin overview: totals across the panel, and what each node uses and has promised. Only
	what the panel knows now; it keeps no history.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import type { Failure, Overview } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import Meter from '#lib/components/app/meter.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { bytesUsed } from '#lib/features/console/units.js';
	import NodePill from '#lib/features/nodes/node-pill.svelte';

	interface Props {
		overview?: Overview;
		failure?: Failure;
		/** When refreshing has failed since. */
		stale?: string;
		onRetry: () => void;
	}

	let { overview, failure, stale = '', onRetry }: Props = $props();

	type Figure = { label: string; value: number; note: string };

	const figures = $derived.by((): Figure[] => {
		if (!overview) return [];
		const { servers, nodes, users, databases, backups, ports } = overview;
		const states = (['running', 'offline', 'asleep', 'crashed', 'suspended', 'unknown'] as const)
			.filter((state) => servers[state] > 0)
			.map((state) => `${servers[state]} ${state}`);
		return [
			{ label: 'Servers', value: servers.total, note: states.join(', ') || 'none yet' },
			{ label: 'Nodes', value: nodes.total, note: `${nodes.online} online` },
			{ label: 'Users', value: users, note: 'accounts' },
			{ label: 'Databases', value: databases, note: 'for all servers' },
			{ label: 'Backups', value: backups.count, note: bytesUsed(backups.size_bytes) },
			{ label: 'Ports used', value: ports.used, note: `of ${ports.total}` }
		];
	});

	type Capacity = Overview['per_node'][number]['memory'];
</script>

<PageHeader title="Overview" description="Totals across the panel and its nodes." />

{#snippet capacity(label: string, node: string, of: Capacity)}
	<div class="flex min-w-0 flex-col gap-1.5">
		<dt class="text-xs text-text-secondary">{label}</dt>
		<dd class="flex flex-col gap-1.5 text-[13px]">
			<span class="font-mono">
				{of.used === null ? 'No reading' : `${bytesUsed(of.used)} used`}
			</span>
			{#if of.total !== null}
				<Meter value={of.used ?? 0} max={of.total} label="{label} used on {node}" />
			{/if}
			<span class="text-text-secondary">
				{bytesUsed(of.allocated)} given to servers{of.total === null
					? ''
					: `, of ${bytesUsed(of.total)}`}
			</span>
		</dd>
	</div>
{/snippet}

{#if stale}
	<p class="text-[13px] text-warning" role="status">Could not refresh. {stale}</p>
{/if}

<LoadState what="overview" {failure} loading={!overview} {onRetry}>
	<dl
		class="grid grid-cols-[repeat(auto-fit,minmax(min(170px,100%),1fr))] gap-px overflow-hidden rounded-lg border border-border bg-border"
	>
		{#each figures as figure (figure.label)}
			<div class="flex flex-col gap-1.5 bg-surface px-4 py-3.5">
				<dt class="text-xs text-text-secondary">{figure.label}</dt>
				<dd class="font-mono text-2xl font-semibold">{figure.value}</dd>
				<dd class="text-xs text-text-secondary">{figure.note}</dd>
			</div>
		{/each}
	</dl>

	{#if overview?.per_node.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><NetworkIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No nodes</h2></Empty.Title>
				<Empty.Description>
					<a class="underline underline-offset-4" href={resolve('/(app)/admin/nodes')}>
						Add a node
					</a> to run servers.
				</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul
			aria-label="Nodes"
			class="grid grid-cols-[repeat(auto-fill,minmax(min(320px,100%),1fr))] gap-3"
		>
			{#each overview?.per_node ?? [] as node (node.id)}
				<li class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4">
					<div class="flex items-start justify-between gap-3">
						<div class="flex min-w-0 flex-col">
							<h2 class="font-medium wrap-anywhere"><UntrustedText text={node.name} /></h2>
							<p class="text-xs text-text-secondary">
								{node.servers}
								{node.servers === 1 ? 'server' : 'servers'}, {node.ports.used} of {node.ports.total}
								ports used
							</p>
						</div>
						<NodePill state={node.state} />
					</div>
					<dl class="grid grid-cols-2 gap-4">
						{@render capacity('Memory', visibleText(node.name), node.memory)}
						{@render capacity('Disk', visibleText(node.name), node.disk)}
					</dl>
				</li>
			{/each}
		</ul>
	{/if}
</LoadState>
