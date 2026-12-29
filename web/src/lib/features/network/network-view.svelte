<!--
	The network page of design 15, without the friendly address and sleeping: the server's
	ports, each with the address players use. It asks the panel through `api`.
-->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type { Failure, Port, PortList, Server } from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import type { NetworkApi } from './api.js';

	interface Props {
		api: NetworkApi;
		server: Server;
		isAdmin: boolean;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
		/** Asks for the server again: its address is that of the primary port. */
		onChanged: () => void;
	}

	let { api: calls, server, isAdmin, onFailure, onChanged }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let list = $state.raw<PortList>();
	let failure = $state.raw<Failure>();
	let stale = $state('');

	let target = $state.raw<Port>();
	let adding = $state(false);
	let editing = $state(false);
	let removing = $state(false);
	let limiting = $state(false);

	let note = $state('');
	let number = $state('');
	let limit = $state('');
	let errors = $state<Record<string, string>>({});

	let heading = $state<HTMLElement | null>(null);
	let poller: Poller | undefined;

	const mayWrite = $derived(server.permissions.includes('network.write'));
	// Every port is on the same public address, the one in the server's own.
	const host = $derived(server.address.slice(0, server.address.lastIndexOf(':')));
	const items = $derived(list?.items ?? []);
	const used = $derived(items.filter((port) => !port.primary).length);
	// Admins may go past the limit; nobody can without a free port on the node.
	const full = $derived(!!list && (!list.available || (!isAdmin && used >= list.limit)));
	const why = $derived.by(() => {
		if (!list || !mayWrite || !full) return '';
		if (!list.available) return 'The node has no free port.';
		if (list.limit === 0) return 'Only an admin can add ports to this server.';
		return 'The server has as many extra ports as it may.';
	});

	async function load(signal?: AbortSignal) {
		const result = await api.list(signal);
		if (signal?.aborted) return;
		if (result.ok) {
			list = result.data;
			failure = undefined;
			stale = '';
		} else if (list) stale = result.message;
		else failure = result;
	}

	onMount(() => {
		poller = pollWhileVisible(load, 30_000);
		return () => poller?.stop();
	});

	function changed(message: string) {
		toast(message, { description: 'It takes effect at the next start.' });
		poller?.now();
		onChanged();
	}

	function openAdd() {
		note = '';
		number = '';
		adding = true;
	}

	async function add() {
		const typed = number.trim();
		if (typed && !(/^\d+$/.test(typed) && Number(typed) >= 1024 && Number(typed) <= 65535)) {
			errors = { port: 'A port from 1024 to 65535.' };
			return undefined;
		}
		const result = await api.add({ note: note.trim(), port: typed ? Number(typed) : undefined });
		if (result.ok) changed('Port added');
		return result;
	}

	async function saveNote() {
		if (!target) return undefined;
		const result = await api.update(target.id, { note: note.trim() });
		if (result.ok) {
			toast('Note saved');
			poller?.now();
		}
		return result;
	}

	async function makePrimary(port: Port) {
		const result = await api.update(port.id, { primary: true });
		if (result.ok) changed(`${port.port} is now the primary port`);
		else if (result.code !== 'unauthenticated') {
			toast.error(`Could not change the primary port. ${result.message}`);
		}
	}

	async function saveLimit() {
		const value = Number(limit.trim());
		if (!limit.trim() || !Number.isInteger(value) || value < 0 || value > 100) {
			errors = { limit: 'A whole number from 0 to 100.' };
			return undefined;
		}
		const result = await api.setLimit(value);
		if (result.ok) {
			if (list) list = { ...list, limit: result.data.limit };
			toast('Limit saved');
		}
		return result;
	}

	const columns = '@3xl:grid-cols-[minmax(0,1.4fr)_minmax(0,1.4fr)_6rem_18rem]';
</script>

{#snippet actions()}
	{#if isAdmin}
		<Button
			variant="secondary"
			disabled={!list}
			onclick={() => {
				limit = String(list?.limit ?? '');
				limiting = true;
			}}
		>
			Change limit
		</Button>
	{/if}
	{#if mayWrite}
		<Button disabled={!list || full} onclick={openAdd}>
			<PlusIcon aria-hidden="true" />Add port
		</Button>
	{/if}
{/snippet}

<div bind:this={heading} tabindex="-1" class="outline-none">
	<PageHeader
		title="Network"
		description={list
			? `${used} of ${list.limit} extra ports used. Each is open for TCP and UDP.`
			: 'Ports and addresses players use to connect.'}
		{actions}
		level={2}
	/>
</div>

<p class="text-[13px] text-text-secondary">
	A change to the ports takes effect the next time the server starts.
</p>
{#if why}
	<p class="text-[13px] text-text-secondary">{why}</p>
{/if}
{#if stale}
	<p class="text-[13px] text-warning" role="status">Could not refresh. {stale}</p>
{/if}

<LoadState
	what="ports"
	{failure}
	loading={!list}
	onRetry={() => {
		failure = undefined;
		poller?.now();
	}}
>
	<div class="@container overflow-hidden rounded-lg border border-border bg-surface">
		<div
			class="hidden gap-4 border-b border-border px-4 py-2.5 text-xs text-text-secondary @3xl:grid {columns}"
			aria-hidden="true"
		>
			<span>Address</span><span>Used for</span><span>Type</span>
		</div>
		<ul aria-label="Ports">
			{#each items as port (port.id)}
				{const address = $derived(`${host}:${port.port}`)}
				<li
					class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-4 gap-y-3 border-b border-border px-4 py-3.5 text-[13px] last:border-0 {columns}"
				>
					<span class="flex min-w-0 items-center gap-1">
						<span class="min-w-0 font-mono break-all">{address}</span>
						<Button
							variant="ghost"
							size="icon"
							aria-label="Copy {address}"
							onclick={() => copyText(address, 'Address')}
						>
							<CopyIcon aria-hidden="true" />
						</Button>
					</span>
					<span class="order-3 col-span-2 min-w-0 wrap-anywhere @3xl:order-none @3xl:col-span-1">
						{#if port.note}
							<UntrustedText text={port.note} />
						{:else}
							<span class="text-text-tertiary">No note</span>
						{/if}
					</span>
					<span>
						<Pill
							tone={port.primary ? 'running' : 'neutral'}
							label={port.primary ? 'Primary' : 'Extra'}
						/>
					</span>
					{#if mayWrite}
						<span class="order-4 col-span-2 flex flex-wrap justify-end gap-2 @3xl:col-span-1">
							<Button
								variant="secondary"
								onclick={() => {
									target = port;
									note = port.note;
									editing = true;
								}}
							>
								Edit note<span class="sr-only"> of port {port.port}</span>
							</Button>
							{#if !port.primary}
								<Button variant="secondary" onclick={() => makePrimary(port)}>
									Make primary<span class="sr-only"> port {port.port}</span>
								</Button>
								<Button
									variant="destructive"
									onclick={() => {
										target = port;
										removing = true;
									}}
								>
									Remove<span class="sr-only"> port {port.port}</span>
								</Button>
							{/if}
						</span>
					{/if}
				</li>
			{/each}
		</ul>
	</div>
</LoadState>

<FormDialog bind:open={adding} bind:errors title="Add port" action="Add port" submit={add}>
	<TextField
		label="Note (optional)"
		bind:value={note}
		error={errors.note}
		maxlength={64}
		hint="What the port is for, such as a web map."
	/>
	{#if isAdmin}
		<TextField
			label="Port (optional)"
			type="number"
			mono
			bind:value={number}
			error={errors.port}
			hint="The lowest free one when left empty."
		/>
	{/if}
</FormDialog>

<FormDialog
	bind:open={editing}
	bind:errors
	title="Note for port {target?.port}"
	action="Save"
	submit={saveNote}
>
	<TextField label="Note" bind:value={note} error={errors.note} maxlength={64} />
</FormDialog>

<FormDialog
	bind:open={limiting}
	bind:errors
	title="Port limit"
	description="How many extra ports people may add to this server. Admins may always add more."
	action="Save"
	submit={saveLimit}
>
	<TextField label="Limit" type="number" mono bind:value={limit} error={errors.limit} />
</FormDialog>

<ConfirmDialog
	bind:open={removing}
	title="Remove port {target?.port}?"
	description="The server no longer has it from its next start."
	action="Remove port"
	run={async () => {
		const result = await api.remove(target?.id ?? '');
		if (result.ok) changed('Port removed');
		return result;
	}}
	focusAfter={() => heading}
/>
