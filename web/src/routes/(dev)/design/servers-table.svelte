<script lang="ts">
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import Meter from '#lib/components/app/meter.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
	import { servers } from './sample.js';

	/** The name of the row drawn as selected, if any. */
	let { selected }: { selected?: string } = $props();
</script>

<Table.Root>
	<Table.Header>
		<Table.Row>
			<Table.Head>Name</Table.Head>
			<Table.Head>Status</Table.Head>
			<Table.Head>Address</Table.Head>
			<Table.Head class="text-right">CPU</Table.Head>
			<Table.Head>Memory</Table.Head>
			<Table.Head>Node</Table.Head>
			<Table.Head><span class="sr-only">Actions</span></Table.Head>
		</Table.Row>
	</Table.Header>
	<Table.Body>
		{#each servers as server (server.name)}
			<Table.Row data-state={server.name === selected ? 'selected' : undefined}>
				<Table.Cell>
					<div class="flex items-center gap-3">
						<ElementTile symbol={server.symbol} />
						<div class="flex flex-col">
							<span class="font-medium">{server.name}</span>
							<span class="text-xs text-text-secondary">{server.game}</span>
						</div>
					</div>
				</Table.Cell>
				<Table.Cell><StatusPill state={server.state} /></Table.Cell>
				<Table.Cell class="font-mono text-[13px] text-text-secondary">{server.address}</Table.Cell>
				<Table.Cell class="text-right font-mono text-[13px]">{server.cpu}%</Table.Cell>
				<Table.Cell>
					<div class="flex w-28 flex-col gap-1.5">
						<span class="font-mono text-xs text-text-secondary">
							{server.memoryUsed.toFixed(1)} / {server.memoryLimit} GB
						</span>
						<Meter value={server.memoryUsed} max={server.memoryLimit} label="Memory used" />
					</div>
				</Table.Cell>
				<Table.Cell class="font-mono text-[13px] text-text-secondary">{server.node}</Table.Cell>
				<Table.Cell class="w-0 text-right">
					<Button
						variant="ghost"
						size="icon-sm"
						class="text-text-secondary"
						aria-label="Actions for {server.name}"
					>
						<EllipsisIcon />
					</Button>
				</Table.Cell>
			</Table.Row>
		{/each}
	</Table.Body>
</Table.Root>
