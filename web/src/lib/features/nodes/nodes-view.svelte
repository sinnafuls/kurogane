<!--
	The nodes screen of design 19: heading, and the nodes as a table or, where the table does
	not fit, as cards. It holds no data of its own.
-->
<script lang="ts">
	import NetworkIcon from '@lucide/svelte/icons/network';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import WifiOffIcon from '@lucide/svelte/icons/wifi-off';
	import type { Snippet } from 'svelte';
	import type { Node } from '#lib/api/panel.js';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import Meter from '#lib/components/app/meter.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
	import NodeActions, { type NodeAction } from './node-actions.svelte';
	import NodePill from './node-pill.svelte';

	interface Props {
		status: 'loading' | 'ready' | 'error';
		nodes: Node[];
		/** When refreshing has failed since, the time of the answer that is on screen. */
		staleSince?: number | null;
		/** True when there are more nodes than the list holds. */
		partial?: boolean;
		onRetry?: () => void;
		onAction: (node: Node, action: NodeAction) => void;
		/** Buttons beside the heading. */
		actions?: Snippet;
	}

	let {
		status,
		nodes,
		staleSince = null,
		partial = false,
		onRetry,
		onAction,
		actions
	}: Props = $props();

	// The table needs this much room, and is given it as its least width. How much there is
	// depends on the window and on whether the sidebar is open, so the list itself is
	// measured, not the window. Where the table does not fit there are cards.
	const TABLE_WIDTH = 1080;
	// The table appears with this much to spare and stays until it no longer fits, so a
	// scroll bar that comes or goes with the change of layout cannot change it back.
	const SPARE = 20;

	let width = $state(0);
	let fits = false;
	const roomy = $derived.by(() => {
		if (width >= TABLE_WIDTH + SPARE) fits = true;
		else if (width < TABLE_WIDTH) fits = false;
		return fits;
	});

	const loading = $derived(status === 'loading');
	const placeholders = [0, 1];

	const description = $derived.by(() => {
		if (status === 'loading') return 'Loading nodes';
		if (status === 'error') return 'The list could not be loaded';
		if (nodes.length === 0) return 'No nodes';
		const online = nodes.filter((node) => node.state === 'online').length;
		return `${online} of ${nodes.length} ${nodes.length === 1 ? 'node' : 'nodes'} online`;
	});

	// "3 s ago" has to move on between answers from the panel.
	let now = $state(Date.now());
	$effect(() => {
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	const clock = new Intl.DateTimeFormat(undefined, { timeStyle: 'short' });
	const GIGABYTE = 1024 ** 3;

	/** Gigabytes: whole numbers from 100 up, one decimal below. */
	function amount(bytes: number, exact: boolean): string {
		const value = bytes / GIGABYTE;
		if (value >= 100) return String(Math.round(value));
		return exact ? value.toFixed(1) : String(Number(value.toFixed(1)));
	}

	interface Figure {
		label: string;
		used: string | null;
		total: string | null;
		value: number;
		max: number;
	}

	/** What a node uses of what it has. Only a node that is online has readings. */
	function figures(node: Node): Figure[] {
		const usage = node.state === 'online' ? node.usage : null;
		const system = node.system;
		return [
			{
				label: 'CPU',
				used: usage ? (usage.cpu_percent / 100).toFixed(1) : null,
				total: system ? String(system.cpu_cores) : null,
				value: usage ? usage.cpu_percent / 100 : 0,
				max: system?.cpu_cores ?? 0
			},
			{
				label: 'Memory',
				used: usage ? amount(usage.memory_bytes, true) : null,
				total: system ? `${amount(system.memory_bytes, false)} GB` : null,
				value: usage?.memory_bytes ?? 0,
				max: system?.memory_bytes ?? 0
			},
			{
				label: 'Disk',
				used: usage ? amount(usage.disk_bytes, true) : null,
				total: system ? `${amount(system.disk_bytes, false)} GB` : null,
				value: usage?.disk_bytes ?? 0,
				max: system?.disk_bytes ?? 0
			}
		];
	}

	function machine(node: Node): string {
		return node.system ? `${node.system.os}, ${node.system.arch}` : 'Has not connected yet';
	}

	function lastSeen(node: Node, at: number): string {
		if (!node.last_seen_at) return 'Never';
		const seconds = Math.max(0, Math.floor((at - Date.parse(node.last_seen_at)) / 1000));
		if (seconds < 60) return `${seconds} s ago`;
		if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
		if (seconds < 172_800) return `${Math.floor(seconds / 3600)} h ago`;
		return `${Math.floor(seconds / 86_400)} d ago`;
	}

	const head = 'px-3 first:pl-4';
	const cell = 'px-3';
</script>

{#snippet usage(figure: Figure, node: Node)}
	<span class="flex max-w-[120px] flex-col gap-1.5">
		<span class="font-mono text-[13px] whitespace-nowrap">
			{#if figure.used !== null}
				{figure.used}
			{:else}
				<span aria-hidden="true">–</span><span class="sr-only">No reading</span>
			{/if}
			{#if figure.total !== null}
				<span class="text-text-tertiary">/ {figure.total}</span>
			{/if}
		</span>
		<Meter value={figure.value} max={figure.max} label="{figure.label} used on {node.name}" />
	</span>
{/snippet}

{#snippet mounts(node: Node)}
	{#if node.mounts.length > 0}
		{const paths = $derived(node.mounts.map(visibleText).join(', '))}
		<span class="truncate text-xs leading-4 text-text-secondary" title={paths}>
			Mounts: {paths}
		</span>
	{/if}
{/snippet}

{#snippet update(node: Node)}
	{#if node.update === 'available'}
		<span class="text-xs leading-4 whitespace-nowrap text-warning">Update available</span>
	{/if}
{/snippet}

<PageHeader title="Nodes" {description} {actions} />

{#if status === 'error'}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>Could not load nodes</h2></Empty.Title>
			<Empty.Description>
				The panel did not answer. Check your connection and try again.
			</Empty.Description>
		</Empty.Header>
		{#if onRetry}
			<Empty.Content>
				<Button variant="secondary" onclick={onRetry}>Retry</Button>
			</Empty.Content>
		{/if}
	</Empty.Root>
{:else if status === 'ready' && nodes.length === 0}
	<Empty.Root class="border">
		<Empty.Header>
			<Empty.Media variant="icon"><NetworkIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title><h2>No nodes yet</h2></Empty.Title>
			<Empty.Description>
				A node is a machine that runs game servers. Servers can be created once one is connected.
			</Empty.Description>
		</Empty.Header>
	</Empty.Root>
{:else}
	{#if staleSince !== null}
		<Alert.Root>
			<WifiOffIcon class="text-warning" aria-hidden="true" />
			<Alert.Description class="text-text">
				Cannot reach the panel. This is what it last sent, at {clock.format(staleSince)}.
			</Alert.Description>
		</Alert.Root>
	{/if}

	<div bind:clientWidth={width}>
		{#if roomy}
			<Table.Root class="min-w-[1080px] table-fixed" aria-busy={loading}>
				<!-- The last column holds the actions button, which is 44 px on a touch screen. -->
				<colgroup>
					<col class="w-[17.5%]" />
					<col class="w-[12.5%]" />
					<col class="w-[12%]" />
					<col class="w-[9.5%]" />
					<col class="w-[11%]" />
					<col class="w-[11%]" />
					<col class="w-[6.5%]" />
					<col class="w-[6.5%]" />
					<col class="w-[8.5%]" />
					<col class="w-[5%]" />
				</colgroup>
				<Table.Header>
					<Table.Row>
						<Table.Head scope="col" class={head}>Node</Table.Head>
						<Table.Head scope="col" class={head}>State</Table.Head>
						<Table.Head scope="col" class={head}>Address</Table.Head>
						<Table.Head scope="col" class={head}>CPU</Table.Head>
						<Table.Head scope="col" class={head}>Memory</Table.Head>
						<Table.Head scope="col" class={head}>Disk</Table.Head>
						<Table.Head scope="col" class={head}>Servers</Table.Head>
						<Table.Head scope="col" class={head}>Version</Table.Head>
						<Table.Head scope="col" class={head}>Last seen</Table.Head>
						<Table.Head scope="col" class="px-1"><span class="sr-only">Actions</span></Table.Head>
					</Table.Row>
				</Table.Header>
				<Table.Body class="[&_tr:last-child]:border-0">
					{#if loading}
						{#each placeholders as row (row)}
							<Table.Row class="h-[70px] hover:bg-transparent">
								<Table.Cell class="pr-3 pl-4">
									<span class="flex items-center gap-3">
										<Skeleton class="size-9 rounded-lg" />
										<span class="flex flex-col gap-1.5">
											<Skeleton class="h-3.5 w-24" />
											<Skeleton class="h-3 w-20" />
										</span>
									</span>
								</Table.Cell>
								<Table.Cell class={cell}><Skeleton class="h-6 w-20 rounded-full" /></Table.Cell>
								<Table.Cell class={cell}><Skeleton class="h-3.5 w-24" /></Table.Cell>
								{#each [0, 1, 2] as bar (bar)}
									<Table.Cell class={cell}>
										<span class="flex max-w-[120px] flex-col gap-1.5">
											<Skeleton class="h-3.5 w-16" />
											<Skeleton class="h-1 w-full rounded-xs" />
										</span>
									</Table.Cell>
								{/each}
								<Table.Cell class={cell}><Skeleton class="h-3.5 w-4" /></Table.Cell>
								<Table.Cell class={cell}><Skeleton class="h-3.5 w-10" /></Table.Cell>
								<Table.Cell class={cell}><Skeleton class="h-3.5 w-14" /></Table.Cell>
								<Table.Cell class="px-1"></Table.Cell>
							</Table.Row>
						{/each}
					{:else}
						{#each nodes as node (node.id)}
							<Table.Row class="h-[70px]">
								<th scope="row" class="py-2.5 pr-3 pl-4 text-left align-middle font-normal">
									<span class="flex items-center gap-3">
										<ElementTile symbol="Cu" size={36} accent />
										<span class="flex min-w-0 flex-col">
											<span class="truncate font-medium">{node.name}</span>
											<span class="truncate text-xs leading-4 text-text-secondary">
												{machine(node)}
											</span>
											{@render mounts(node)}
										</span>
									</span>
								</th>
								<Table.Cell class={cell}>
									<span class="flex flex-col items-start gap-1">
										<NodePill state={node.state} />
										{@render update(node)}
									</span>
								</Table.Cell>
								<Table.Cell class="{cell} truncate font-mono text-[13px] text-text-secondary">
									<span data-private>{node.public_address}</span>
								</Table.Cell>
								{#each figures(node) as figure (figure.label)}
									<Table.Cell class={cell}>{@render usage(figure, node)}</Table.Cell>
								{/each}
								<Table.Cell class="{cell} font-mono text-[13px]">{node.server_count}</Table.Cell>
								<Table.Cell class="{cell} truncate font-mono text-[13px] text-text-secondary">
									{#if node.system}
										{node.system.version}
									{:else}
										<span aria-hidden="true">–</span><span class="sr-only">Unknown</span>
									{/if}
								</Table.Cell>
								<Table.Cell class="{cell} text-[13px] text-text-secondary">
									{lastSeen(node, now)}
								</Table.Cell>
								<Table.Cell class="px-1 py-0">
									<NodeActions {node} {onAction} />
								</Table.Cell>
							</Table.Row>
						{/each}
					{/if}
				</Table.Body>
			</Table.Root>
		{:else}
			<!--
				A card is at least 360 px, which its three figures need side by side. Cards show
				only where the table does not fit, so there are never more than two in a row.
			-->
			<ul
				class="grid grid-cols-[repeat(auto-fill,minmax(min(360px,100%),1fr))] gap-3"
				aria-busy={loading}
			>
				{#if loading}
					{#each placeholders as card (card)}
						<li
							class="flex h-[238px] flex-col gap-4 rounded-lg border border-border bg-surface p-4"
						>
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
					{#each nodes as node (node.id)}
						<li class="flex flex-col gap-4 rounded-lg border border-border bg-surface p-4">
							<div class="flex items-start gap-3">
								<ElementTile symbol="Cu" size={36} accent />
								<div class="flex min-w-0 flex-1 flex-col">
									<h2 class="truncate font-medium">{node.name}</h2>
									<p class="truncate text-xs leading-4 text-text-secondary">{machine(node)}</p>
									{@render mounts(node)}
								</div>
								<div class="-mt-1.5 -mr-2 flex-none">
									<NodeActions {node} {onAction} />
								</div>
							</div>

							<div class="flex flex-wrap items-center gap-x-3 gap-y-1.5">
								<NodePill state={node.state} />
								{@render update(node)}
								<span class="font-mono text-[13px] wrap-anywhere text-text-secondary">
									<span data-private>{node.public_address}</span>
								</span>
							</div>

							<dl class="grid grid-cols-3 gap-x-4 gap-y-1.5">
								{#each figures(node) as figure (figure.label)}
									<div class="flex min-w-0 flex-col gap-1.5">
										<dt class="text-xs text-text-secondary">{figure.label}</dt>
										<dd>{@render usage(figure, node)}</dd>
									</div>
								{/each}
							</dl>

							<dl
								class="grid grid-cols-3 gap-x-4 border-t border-border-subtle pt-3 text-[13px] [&_dt]:text-xs [&_dt]:text-text-secondary"
							>
								<div class="flex min-w-0 flex-col gap-0.5">
									<dt>Servers</dt>
									<dd class="font-mono">{node.server_count}</dd>
								</div>
								<div class="flex min-w-0 flex-col gap-0.5">
									<dt>Version</dt>
									<dd class="truncate font-mono">
										{#if node.system}
											{node.system.version}
										{:else}
											<span aria-hidden="true">–</span><span class="sr-only">Unknown</span>
										{/if}
									</dd>
								</div>
								<div class="flex min-w-0 flex-col gap-0.5">
									<dt>Last seen</dt>
									<dd class="truncate">{lastSeen(node, now)}</dd>
								</div>
							</dl>
						</li>
					{/each}
				{/if}
			</ul>
		{/if}
	</div>

	{#if partial && !loading}
		<p class="text-[13px] text-text-secondary">
			Only the newest {nodes.length} nodes are listed. There are more.
		</p>
	{/if}
{/if}
