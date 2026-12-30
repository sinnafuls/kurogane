<!--
	Copying a server into a new one, for admins. The copy is a job of the new server, whose
	console shows how far it is and cancels it.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import type { UserEntry } from '#lib/api/accounts.js';
	import type { Node, Server } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import type { SettingsApi } from './api.js';
	import SettingsSection from './settings-section.svelte';

	interface Props {
		api: SettingsApi;
		server: Server;
	}

	let { api, server }: Props = $props();

	const uid = $props.id();
	const off = $derived(['offline', 'crashed'].includes(server.status.state));
	/** Why it cannot be cloned now. */
	const why = $derived(
		openChange(server.id)
			? 'It cannot be cloned while a change is under way.'
			: off
				? undefined
				: 'Stop the server first. It can be cloned while it is off.'
	);

	let cloning = $state(false);
	let nodes = $state.raw<Node[]>([]);
	let users = $state.raw<UserEntry[]>([]);
	let unlisted = $state('');
	let name = $state('');
	let node = $state('');
	let owner = $state('');
	let errors = $state<Record<string, string>>({});

	async function load() {
		unlisted = '';
		const [allNodes, people] = await Promise.all([api.nodes(), api.users()]);
		if (allNodes.ok) nodes = allNodes.data.items;
		else unlisted = allNodes.message;
		if (people.ok) users = people.data.items;
		else unlisted = people.message;
	}

	let asked = false;
	onMount(() => () => (asked = false));

	function open() {
		name = `${server.name} copy`.slice(0, 64);
		node = server.node.id;
		owner = server.owner_id;
		cloning = true;
		if (!asked || unlisted) void load();
		asked = true;
	}

	async function clone() {
		if (!name.trim()) {
			errors = { name: 'Enter a name.' };
			return undefined;
		}
		const result = await api.clone({ name: name.trim(), node_id: node, owner_id: owner });
		if (result.ok) void goto(resolve('/(app)/servers/[id]', { id: result.data.server.id }));
		return result;
	}
</script>

<SettingsSection
	title="Clone server"
	description="Makes a new server with the same template, settings, limits, tags and files, on new ports."
>
	{#if why}
		<p id="{uid}-why" class="text-[13px] text-text-secondary">{why}</p>
	{/if}
	<div>
		<Button
			variant="secondary"
			disabled={why !== undefined}
			aria-describedby={why ? `${uid}-why` : undefined}
			onclick={open}
		>
			Clone server
		</Button>
	</div>
</SettingsSection>

<FormDialog
	bind:open={cloning}
	bind:errors
	title="Clone {visibleText(server.name)}"
	description="Members, schedules, databases, backups, addresses, mounts and SFTP passwords are not copied. The new server is not started."
	action="Clone server"
	blocked={why}
	submit={clone}
>
	<TextField label="Name of the new server" bind:value={name} error={errors.name} maxlength={64} />
	<SelectField label="Node" bind:value={node} error={errors.node_id}>
		{#if nodes.length === 0}
			<option value={server.node.id}>{visibleText(server.node.name)}</option>
		{/if}
		{#each nodes as one (one.id)}
			<option value={one.id} disabled={one.state !== 'online'}>
				{visibleText(one.name)}{one.state === 'online' ? '' : ' (not connected)'}
			</option>
		{/each}
	</SelectField>
	<SelectField label="Owner" bind:value={owner} error={errors.owner_id}>
		{#if users.length === 0}
			<option value={server.owner_id}>The same owner</option>
		{/if}
		{#each users as entry (entry.user.id)}
			<option value={entry.user.id}>{entry.user.username} ({entry.user.email})</option>
		{/each}
	</SelectField>
	{#if unlisted}
		<p class="text-[13px] text-warning" role="alert">
			Could not load the nodes and people. {unlisted}
		</p>
	{/if}
</FormDialog>
