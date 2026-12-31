<!--
	Private networks, which let servers of one owner on one node reach each other by an alias.
	Their owners and admins see them.
-->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import WaypointsIcon from '@lucide/svelte/icons/waypoints';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { UserEntry } from '#lib/api/accounts.js';
	import type { Failure, Node, Result, Server } from '#lib/api/panel.js';
	import type {
		PrivateNetwork,
		PrivateNetworkServer,
		PrivateNetworksApi
	} from '#lib/api/private-networks.js';
	import { copyText } from '#lib/clipboard.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill, { type Tone } from '#lib/components/app/pill.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';

	type Items<T> = (signal?: AbortSignal) => Promise<Result<{ items: T[] }>>;

	interface Props {
		api: PrivateNetworksApi;
		me: { id: string };
		/** The servers that the reader can see. */
		servers: Items<Server>;
		/** For admins, who may choose any node and any owner. */
		admin?: { nodes: Items<Node>; users: Items<UserEntry> };
	}

	let { api, me, servers: listServers, admin }: Props = $props();

	/** Between two looks at what the nodes have said, while a server is in a network. */
	const AGAIN = 5_000;

	let networks = $state.raw<PrivateNetwork[]>();
	let servers = $state.raw<Server[]>([]);
	let nodes = $state.raw<Node[]>([]);
	let users = $state.raw<UserEntry[]>([]);
	let failure = $state.raw<Failure>();

	let addButton = $state<HTMLElement | null>(null);
	let errors = $state<Record<string, string>>({});
	let creating = $state(false);
	let form = $state({ name: '', node_id: '', owner_id: '' });
	let renaming = $state.raw<PrivateNetwork>();
	let renameOpen = $state(false);
	let name = $state('');
	/** The network that a server joins, or whose member gets another alias. */
	let joining = $state.raw<{ network: PrivateNetwork; member?: PrivateNetworkServer }>();
	let joinOpen = $state(false);
	let chosen = $state({ server: '', alias: '' });
	let leaving = $state.raw<{ network: PrivateNetwork; member: PrivateNetworkServer }>();
	let leaveOpen = $state(false);
	let removing = $state.raw<PrivateNetwork>();
	let removeOpen = $state(false);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const [list, seen, allNodes, allUsers] = await Promise.all([
			api.list(own.signal),
			listServers(own.signal),
			admin?.nodes(own.signal),
			admin?.users(own.signal)
		]);
		if (own.signal.aborted) return;
		if (!list.ok) failure = list;
		else if (!seen.ok) failure = seen;
		else if (allNodes && !allNodes.ok) failure = allNodes;
		else if (allUsers && !allUsers.ok) failure = allUsers;
		else {
			servers = seen.data.items;
			nodes = allNodes?.data.items ?? [];
			users = allUsers?.data.items ?? [];
			networks = list.data;
		}
	}

	/** As `load`, but what is on the screen stays when the panel does not answer. */
	async function refresh() {
		const own = request;
		const [list, seen] = await Promise.all([api.list(own?.signal), listServers(own?.signal)]);
		if (own !== request || own?.signal.aborted) return;
		if (seen.ok) servers = seen.data.items;
		if (list.ok) networks = list.data;
	}

	// Also once all is connected: a node can go away at any time.
	const watched = $derived(networks?.some((network) => network.servers.length > 0));

	$effect(() => {
		if (!watched) return;
		const timer = setInterval(() => void refresh(), AGAIN);
		return () => clearInterval(timer);
	});

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	/** Where a network can be made: anywhere for an admin, else where they own a server. */
	const places = $derived(
		admin
			? nodes.map(({ id, name }) => ({ id, name }))
			: [
					...new Map(
						servers
							.filter((server) => server.owner_id === me.id)
							.map((server) => [server.node.id, server.node])
					).values()
				]
	);

	const taken = $derived(
		new Set(networks?.flatMap((network) => network.servers.map((member) => member.id)))
	);
	/** What can join the network: the owner's servers on its node that are in none. */
	const candidates = $derived(
		servers.filter(
			(server) =>
				server.owner_id === joining?.network.owner.id &&
				server.node.id === joining?.network.node.id &&
				server.permissions.includes('network.write') &&
				!taken.has(server.id)
		)
	);

	function connection(
		network: PrivateNetwork,
		member: PrivateNetworkServer
	): { tone: Tone; label: string; why?: string } {
		if (network.node.needs_update) return { tone: 'warning', label: 'Node needs an update' };
		if (member.applied === true) return { tone: 'running', label: 'Connected' };
		if (member.applied === null) return { tone: 'neutral', label: 'Not applied yet' };
		const status = servers.find((server) => server.id === member.id)?.status;
		if (status?.state === 'unknown') return { tone: 'warning', label: 'Node offline' };
		return { tone: 'danger', label: 'Not connected', why: status?.problem ?? undefined };
	}

	/** The panel's message for a name that is taken belongs to the field. */
	function beside(result: Result<unknown>, field: string) {
		if (!result.ok && result.code === 'name_taken') result.fields[field] ??= result.message;
		return result;
	}

	const put = (saved: PrivateNetwork) =>
		(networks = [...(networks ?? []).filter((other) => other.id !== saved.id), saved].sort((a, b) =>
			a.name.localeCompare(b.name)
		));

	function create() {
		form = { name: '', node_id: places.length === 1 ? places[0]!.id : '', owner_id: me.id };
		creating = true;
	}

	async function add() {
		const wrong: Record<string, string> = {};
		if (!form.name.trim()) wrong.name = 'Fill this in.';
		if (!form.node_id) wrong.node_id = 'Choose a node.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.create({
			name: form.name.trim(),
			node_id: form.node_id,
			...(admin ? { owner_id: form.owner_id } : {})
		});
		if (result.ok) {
			put(result.data);
			toast('Network added');
		}
		return beside(result, 'name');
	}

	async function rename() {
		if (!name.trim()) {
			errors = { name: 'Fill this in.' };
			return undefined;
		}
		const result = await api.rename(renaming!.id, name.trim());
		if (result.ok) {
			put(result.data);
			toast('Network renamed');
		}
		return beside(result, 'name');
	}

	function join(network: PrivateNetwork, member?: PrivateNetworkServer) {
		joining = { network, member };
		chosen = { server: member?.id ?? '', alias: member?.alias ?? '' };
		joinOpen = true;
	}

	async function save() {
		const wrong: Record<string, string> = {};
		if (!chosen.server) wrong.server = 'Choose a server.';
		if (!chosen.alias.trim()) wrong.alias = 'Fill this in.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.join(joining!.network.id, chosen.server, chosen.alias.trim());
		if (result.ok) {
			put(result.data);
			toast(joining!.member ? 'Alias changed' : 'Server added');
		}
		return beside(result, 'alias');
	}

	/** What is already gone is as good as removed. */
	async function gone(sent: Promise<Result<void>>): Promise<Result<void>> {
		const result = await sent;
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}
</script>

{#snippet actions()}
	<Button bind:ref={addButton} disabled={!networks || places.length === 0} onclick={create}>
		<PlusIcon aria-hidden="true" />Add network
	</Button>
{/snippet}

<PageHeader
	title="Private networks"
	description="Let servers of one owner on one node reach each other, such as a proxy and its backends."
	{actions}
/>

<p class="rounded-lg border border-border bg-surface p-4 text-[13px] leading-5">
	Every port of a server is open to the others in its network, also those that are not published,
	such as RCON. Add only servers that you trust with each other.
</p>

<LoadState what="private networks" {failure} loading={!networks} onRetry={load}>
	{#if networks?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><WaypointsIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No private networks</h2></Empty.Title>
				<Empty.Description>
					{places.length === 0
						? 'A network is made on a node where you own a server, and you own none.'
						: 'Without one, servers reach each other only through their public ports.'}
				</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		{#each networks ?? [] as network (network.id)}
			{const shown = $derived(visibleText(network.name))}
			<section
				aria-label={shown}
				class="overflow-hidden rounded-lg border border-border bg-surface"
			>
				<div
					class="flex flex-wrap items-center justify-between gap-3 border-b border-border px-4 py-4 sm:px-5"
				>
					<div class="flex min-w-0 flex-1 basis-48 flex-col gap-0.5">
						<h2 class="text-sm font-medium wrap-anywhere"><UntrustedText text={network.name} /></h2>
						<span class="text-[13px] wrap-anywhere text-text-secondary">
							On <UntrustedText text={network.node.name} />{network.owner.id === me.id
								? ''
								: `, owned by ${visibleText(network.owner.username)}`}
						</span>
					</div>
					<div class="flex flex-wrap gap-2">
						<Button variant="secondary" onclick={() => join(network)}>
							Add server<span class="sr-only"> to {shown}</span>
						</Button>
						<Button
							variant="secondary"
							onclick={() => {
								renaming = network;
								name = network.name;
								renameOpen = true;
							}}
						>
							Rename<span class="sr-only"> {shown}</span>
						</Button>
						<Button
							variant="destructive"
							onclick={() => {
								removing = network;
								removeOpen = true;
							}}
						>
							Delete<span class="sr-only"> {shown}</span>
						</Button>
					</div>
				</div>
				{#if network.servers.length === 0}
					<p class="px-4 py-4 text-[13px] text-text-secondary sm:px-5">No servers in it.</p>
				{:else}
					<ul>
						{#each network.servers as member (member.id)}
							{const now = $derived(connection(network, member))}
							{const called = $derived(visibleText(member.name))}
							{const reached = $derived(`${member.alias}:${member.port}`)}
							<li
								class="flex flex-wrap items-center justify-between gap-3 border-b border-border px-4 py-3 last:border-0 sm:px-5"
							>
								<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
									<span class="flex flex-wrap items-center gap-x-3 gap-y-0.5">
										<h3 class="font-medium wrap-anywhere"><UntrustedText text={member.name} /></h3>
										<Pill tone={now.tone} label={now.label} />
									</span>
									<span class="flex min-w-0 items-center gap-1">
										<span class="font-mono text-xs break-all text-text-secondary">
											{member.alias}<span class="whitespace-nowrap">:{member.port}</span>
										</span>
										<Button
											variant="ghost"
											size="icon-sm"
											aria-label="Copy {reached}"
											onclick={() => copyText(reached, 'Address')}
										>
											<CopyIcon aria-hidden="true" />
										</Button>
									</span>
									{#if now.why}
										<span class="wrap-anywhere text-danger"><UntrustedText text={now.why} /></span>
									{/if}
								</div>
								<div class="flex flex-wrap gap-2">
									<Button variant="secondary" onclick={() => join(network, member)}>
										Change alias<span class="sr-only"> of {called}</span>
									</Button>
									<Button
										variant="secondary"
										onclick={() => {
											leaving = { network, member };
											leaveOpen = true;
										}}
									>
										Remove<span class="sr-only"> {called}</span>
									</Button>
								</div>
							</li>
						{/each}
					</ul>
				{/if}
			</section>
		{/each}
	{/if}
</LoadState>

<FormDialog bind:open={creating} bind:errors title="Add network" action="Add network" submit={add}>
	<TextField label="Name" bind:value={form.name} error={errors.name} maxlength={64} />
	{#if admin}
		<SelectField label="Owner" bind:value={form.owner_id} error={errors.owner_id}>
			{#each users as entry (entry.user.id)}
				<option value={entry.user.id}>{visibleText(entry.user.username)}</option>
			{/each}
		</SelectField>
	{/if}
	<SelectField
		label="Node"
		bind:value={form.node_id}
		error={errors.node_id}
		hint="Only servers on this node can be in it."
	>
		<option value="">Choose a node</option>
		{#each places as node (node.id)}
			<option value={node.id}>{visibleText(node.name)}</option>
		{/each}
	</SelectField>
</FormDialog>

<FormDialog
	bind:open={renameOpen}
	bind:errors
	title="Rename network"
	action="Save changes"
	submit={rename}
>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />
</FormDialog>

<FormDialog
	bind:open={joinOpen}
	bind:errors
	title={joining?.member
		? `Change the alias of ${visibleText(joining.member.name)}`
		: `Add a server to ${visibleText(joining?.network.name ?? '')}`}
	action={joining?.member ? 'Save changes' : 'Add server'}
	blocked={!joining?.member && candidates.length === 0
		? 'No server can be added: the owner has none on this node that is in no network.'
		: undefined}
	submit={save}
>
	{#if !joining?.member}
		<SelectField label="Server" bind:value={chosen.server} error={errors.server}>
			<option value="">Choose a server</option>
			{#each candidates as server (server.id)}
				<option value={server.id}>{visibleText(server.name)}</option>
			{/each}
		</SelectField>
	{/if}
	<TextField
		label="Alias"
		mono
		bind:value={chosen.alias}
		error={errors.alias ?? (joining?.member ? errors.server : undefined)}
		hint="How the others reach it: a-z, 0-9 and “-”, such as lobby."
		maxlength={32}
		autocapitalize="off"
		spellcheck={false}
	/>
</FormDialog>

<ConfirmDialog
	bind:open={leaveOpen}
	title="Remove {visibleText(leaving?.member.name ?? '')}?"
	description="The others in the network no longer reach it, nor it them. This also holds for a running server."
	action="Remove server"
	run={() => gone(api.leave(leaving!.network.id, leaving!.member.id))}
	onDone={() => {
		const { network, member } = leaving!;
		put({ ...network, servers: network.servers.filter((other) => other.id !== member.id) });
		toast('Server removed');
	}}
	focusAfter={() => addButton}
/>

<ConfirmDialog
	bind:open={removeOpen}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="Its servers leave it, also while they run. The servers and their files stay."
	action="Delete network"
	run={() => gone(api.remove(removing!.id))}
	onDone={() => {
		networks = networks?.filter((other) => other.id !== removing?.id);
		toast('Network deleted');
	}}
	focusAfter={() => addButton}
/>
