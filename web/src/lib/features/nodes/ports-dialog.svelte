<!-- The ports of one node that servers can be given, and a form that adds a range of them. -->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import {
		createAllocations,
		listAllocations,
		type Allocation,
		type Failure,
		type Node
	} from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { parsePorts, portRanges, rangeText } from './ports.js';

	interface Props {
		open: boolean;
		node?: Pick<Node, 'id' | 'name'>;
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
	}

	let { open = $bindable(false), node, onFailure }: Props = $props();

	const uid = $props.id();
	type FieldName = 'ip' | 'ports';

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let allocations = $state.raw<Allocation[]>([]);
	let partial = $state(false);

	let ip = $state('0.0.0.0');
	let ports = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<FieldName, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let added = $state('');

	let ipInput = $state<HTMLInputElement | null>(null);
	let portsInput = $state<HTMLInputElement | null>(null);

	const ranges = $derived(portRanges(allocations));
	const total = $derived(ranges.reduce((sum, range) => sum + range.to - range.from + 1, 0));
	const used = $derived(ranges.reduce((sum, range) => sum + range.used, 0));

	let request: AbortController | undefined;

	async function load(nodeId: string) {
		request?.abort();
		const own = (request = new AbortController());
		const result = await listAllocations(nodeId, own.signal);
		if (own.signal.aborted) return;
		if (!result.ok) {
			onFailure?.(result);
			// What is on screen stays when only a refresh fails.
			if (status !== 'ready') status = 'error';
			return;
		}
		allocations = result.data.items;
		partial = result.data.more;
		status = 'ready';
	}

	// Opening starts afresh.
	$effect(() => {
		const nodeId = open ? node?.id : undefined;
		untrack(() => {
			request?.abort();
			if (!nodeId) return;
			status = 'loading';
			allocations = [];
			ip = '0.0.0.0';
			ports = '';
			pending = false;
			message = '';
			fields = {};
			added = '';
			void load(nodeId);
		});
	});

	async function fail(text: string, focus?: HTMLElement | null) {
		pending = false;
		message = text;
		attempt += 1;
		await tick();
		focus?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending || !node) return;
		added = '';

		const parsed = parsePorts(ports);
		fields = {};
		if (!ip.trim()) fields.ip = 'Enter the address to listen on, such as 0.0.0.0.';
		if ('error' in parsed) fields.ports = parsed.error;
		if (fields.ip || 'error' in parsed) {
			await fail('', fields.ip ? ipInput : portsInput);
			return;
		}

		pending = true;
		const nodeId = node.id;
		const result = await createAllocations(nodeId, { ip: ip.trim(), ports: parsed.ports });
		if (!open || node?.id !== nodeId) return;
		if (!result.ok) {
			onFailure?.(result);
			const known: Partial<Record<FieldName, string>> = {};
			if (result.fields.ip) known.ip = result.fields.ip;
			if (result.fields.ports) known.ports = result.fields.ports;
			fields = known;
			if (known.ip) await fail('', ipInput);
			else if (known.ports) await fail('', portsInput);
			else await fail(result.message);
			return;
		}

		pending = false;
		message = '';
		added = `Added ${parsed.ports.replace('-', '–')} on ${ip.trim()}.`;
		ports = '';
		await load(nodeId);
		portsInput?.focus();
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[520px]">
		<Dialog.Header>
			<Dialog.Title>Ports of {node?.name}</Dialog.Title>
			<Dialog.Description>
				A server can only be given a port that is listed here. Each port is opened for TCP and UDP.
			</Dialog.Description>
		</Dialog.Header>

		<section aria-labelledby="{uid}-list" class="flex flex-col gap-2">
			<div class="flex items-baseline justify-between gap-3">
				<h3 id="{uid}-list" class="text-[13px] font-medium">Ports</h3>
				{#if status === 'ready' && total > 0}
					<p class="text-xs text-text-secondary">
						{total}
						{total === 1 ? 'port' : 'ports'}, {used} in use
					</p>
				{/if}
			</div>

			{#if status === 'loading'}
				<div class="flex flex-col gap-2 rounded-md border border-border p-3" aria-busy="true">
					<Skeleton class="h-4 w-48" />
					<Skeleton class="h-4 w-40" />
					<span class="sr-only">Loading ports</span>
				</div>
			{:else if status === 'error'}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">
						The ports could not be loaded.
						<div class="mt-2.5">
							<Button variant="secondary" size="sm" onclick={() => node && load(node.id)}>
								Retry
							</Button>
						</div>
					</Alert.Description>
				</Alert.Root>
			{:else if ranges.length === 0}
				<p class="rounded-md border border-border p-3 text-[13px] text-text-secondary">
					This node has no ports yet, so no server can be created on it. Add a range below.
				</p>
			{:else}
				<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
				<div
					class="max-h-52 overflow-y-auto rounded-md border border-border"
					role="group"
					aria-labelledby="{uid}-list"
					tabindex="0"
				>
					<table class="w-full text-[13px]">
						<thead class="sr-only">
							<tr>
								<th scope="col">Address</th>
								<th scope="col">Ports</th>
								<th scope="col">In use</th>
							</tr>
						</thead>
						<tbody>
							{#each ranges as range (`${range.ip} ${range.from}`)}
								<tr class="border-b border-border-subtle last:border-0">
									<td class="py-2 pr-3 pl-3 font-mono wrap-anywhere text-text-secondary">
										<span data-private>{range.ip}</span>
									</td>
									<td class="px-3 py-2 font-mono whitespace-nowrap">{rangeText(range)}</td>
									<td class="py-2 pr-3 pl-3 text-right whitespace-nowrap text-text-secondary">
										{range.used} of {range.to - range.from + 1} in use
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
				{#if partial}
					<p class="text-xs text-text-secondary">There are more ports than are listed here.</p>
				{/if}
			{/if}
		</section>

		<form novalidate onsubmit={submit} class="flex flex-col gap-3" aria-labelledby="{uid}-add">
			<h3 id="{uid}-add" class="text-[13px] font-medium">Add ports</h3>

			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}

			<div class="grid gap-3 sm:grid-cols-2">
				<Field.Field>
					<Field.Label for="{uid}-ip">Listen address</Field.Label>
					<Input
						bind:ref={ipInput}
						bind:value={ip}
						id="{uid}-ip"
						name="ip"
						autocomplete="off"
						autocapitalize="none"
						autocorrect="off"
						spellcheck={false}
						class="font-mono"
						aria-required="true"
						aria-invalid={fields.ip ? 'true' : undefined}
						aria-describedby={fields.ip ? `${uid}-ip-error` : undefined}
					/>
					{#if fields.ip}
						{#key attempt}
							<Field.Error id="{uid}-ip-error">{fields.ip}</Field.Error>
						{/key}
					{/if}
				</Field.Field>
				<Field.Field>
					<Field.Label for="{uid}-ports">Port or range</Field.Label>
					<Input
						bind:ref={portsInput}
						bind:value={ports}
						id="{uid}-ports"
						name="ports"
						inputmode="numeric"
						autocomplete="off"
						placeholder="25565-25570"
						class="font-mono"
						aria-required="true"
						aria-invalid={fields.ports ? 'true' : undefined}
						aria-describedby={fields.ports ? `${uid}-ports-error` : undefined}
					/>
					{#if fields.ports}
						{#key attempt}
							<Field.Error id="{uid}-ports-error">{fields.ports}</Field.Error>
						{/key}
					{/if}
				</Field.Field>
			</div>

			<p class="text-[13px] text-text-secondary" role="status">{added}</p>

			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Close</Button>
				<Button type="submit" loading={pending}>Add ports</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
