<script lang="ts">
	import ClippedText from '#lib/components/app/clipped-text.svelte';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import Meter from '#lib/components/app/meter.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import * as Table from '#lib/components/ui/table/index.js';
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
		/** Shows placeholder rows in place of `servers`. */
		loading?: boolean;
		/** With it, each server has a box that selects it. */
		selection?: Selection;
	}

	let { servers, serverHref, onPower, loading = false, selection }: Props = $props();

	const placeholders = [0, 1, 2, 3, 4, 5];
</script>

<Table.Root class="min-w-[1000px] table-fixed" aria-busy={loading}>
	<colgroup>
		<col class="w-[25%] max-[1400px]:w-[23%]" />
		<col class="w-[12%]" />
		<col class="w-[17%] max-[1400px]:w-[19%]" />
		<col class="w-[16%]" />
		<col class="w-[14%]" />
		<col class="w-[10%]" />
		<col class="w-[6%]" />
	</colgroup>
	<Table.Header>
		<Table.Row>
			<Table.Head scope="col">Server</Table.Head>
			<Table.Head scope="col">State</Table.Head>
			<Table.Head scope="col">Address</Table.Head>
			<Table.Head scope="col">CPU</Table.Head>
			<Table.Head scope="col">Memory</Table.Head>
			<Table.Head scope="col">Node</Table.Head>
			<Table.Head scope="col"><span class="sr-only">Actions</span></Table.Head>
		</Table.Row>
	</Table.Header>
	<Table.Body class="[&_tr:last-child]:border-0">
		{#if loading}
			{#each placeholders as row (row)}
				<Table.Row class="h-[62px] hover:bg-transparent">
					<Table.Cell>
						<span class="flex items-center gap-3">
							<Skeleton class="size-9 rounded-lg" />
							<span class="flex flex-col gap-1.5">
								<Skeleton class="h-3.5 w-28" />
								<Skeleton class="h-3 w-20" />
							</span>
						</span>
					</Table.Cell>
					<Table.Cell><Skeleton class="h-6 w-20 rounded-full" /></Table.Cell>
					<Table.Cell><Skeleton class="h-3.5 w-32" /></Table.Cell>
					<Table.Cell><Skeleton class="h-[26px] w-[142px]" /></Table.Cell>
					<Table.Cell>
						<span class="flex max-w-[120px] flex-col gap-1.5">
							<Skeleton class="h-3.5 w-20" />
							<Skeleton class="h-1 w-full rounded-xs" />
						</span>
					</Table.Cell>
					<Table.Cell><Skeleton class="h-3.5 w-20" /></Table.Cell>
					<Table.Cell></Table.Cell>
				</Table.Row>
			{/each}
		{:else}
			{#each servers as server (server.id)}
				<Table.Row class="h-[62px]">
					<th scope="row" class="px-4 py-2.5 text-left align-middle font-normal">
						<span class="flex items-center gap-3">
							{#if selection}
								<ServerPick {server} {selection} />
							{/if}
							<a href={serverHref(server)} class="flex min-w-0 items-center gap-3 rounded-md">
								<ElementTile symbol={server.symbol} size={36} />
								<span class="flex min-w-0 flex-col">
									<span class="truncate font-medium">{server.name}</span>
									<span class="truncate text-xs leading-4 text-text-secondary">
										{server.template}
									</span>
									<ServerMarks {server} />
								</span>
							</a>
						</span>
					</th>
					<Table.Cell><StatusPill state={server.state} /></Table.Cell>
					<Table.Cell class="truncate font-mono text-[13px] text-text-secondary">
						<span data-private>{server.address}</span>
					</Table.Cell>
					<Table.Cell>
						{#if server.cpuPercent !== null}
							<span class="flex items-center gap-3">
								<span class="w-[34px] flex-none font-mono text-[13px]">
									{percent(cpuShare(server.cpuPercent, server.cpuLimitPercent))}
								</span>
								<span class="w-24 flex-none">
									<LiveGraph
										values={server.cpuHistory}
										max={cpuScale(server.cpuLimitPercent)}
										label="CPU of {server.name} over the last minutes"
										height={26}
									/>
								</span>
							</span>
						{:else if server.problem}
							<ClippedText
								text={server.problem}
								label="Problem with {server.name}"
								class="text-[13px] text-danger"
							/>
						{:else}
							<span class="font-mono text-[13px] text-text-secondary" aria-hidden="true">–</span>
							<span class="sr-only">No reading</span>
						{/if}
					</Table.Cell>
					<Table.Cell>
						<span class="flex max-w-[120px] flex-col gap-1.5">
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
						</span>
					</Table.Cell>
					<Table.Cell>
						<ClippedText
							text={server.node}
							label="Node of {server.name}"
							class="font-mono text-[13px] text-text-secondary"
							contentClass="font-mono"
						/>
					</Table.Cell>
					<Table.Cell class="py-0">
						<ServerActions {server} href={serverHref(server)} {onPower} />
					</Table.Cell>
				</Table.Row>
			{/each}
		{/if}
	</Table.Body>
</Table.Root>
