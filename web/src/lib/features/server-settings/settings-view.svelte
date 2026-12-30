<!--
	A server's settings: its name, when it sleeps, importing files, installing it again and
	deleting it, and for admins also who owns it, what it may use, suspending, moving and cloning.
-->
<script lang="ts">
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { consoleServer } from '#lib/features/console/from-api.js';
	import ReinstallDialog from '#lib/features/console/reinstall-dialog.svelte';
	import AdminSettings from './admin-settings.svelte';
	import type { SettingsApi } from './api.js';
	import CloneSection from './clone-section.svelte';
	import ImportSection from './import-section.svelte';
	import { JobWatch } from './job-watch.svelte.js';
	import MoveSection from './move-section.svelte';
	import ServerIcon from './server-icon.svelte';
	import SettingsSection from './settings-section.svelte';
	import SleepSection from './sleep-section.svelte';

	interface Props {
		api: SettingsApi;
		server: Server;
		isAdmin: boolean;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
		onChanged: () => void;
	}

	let { api: calls, server, isAdmin, onFailure, onChanged }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	const uid = $props.id();

	const mayRename = $derived(server.permissions.includes('server.rename'));
	const mayReinstall = $derived(server.permissions.includes('server.reinstall'));
	const mayDelete = $derived(server.permissions.includes('server.delete'));
	const changing = $derived(openChange(server.id) !== undefined);
	const mayImport = $derived(server.permissions.includes('backups.restore'));

	// One socket for the sections that show a job's progress.
	// svelte-ignore state_referenced_locally
	const watch = new JobWatch(server.id, () => onChanged());
	onMount(() => (isAdmin || mayImport ? watch.start() : undefined));

	// A field follows the panel until it is typed in: the first of the two only changes when
	// the stored name does, and not with every look at the server.
	const storedName = $derived(server.name);
	let name = $derived(storedName);
	let nameError = $state('');
	let saving = $state(false);

	let reinstalling = $state(false);
	let deleting = $state(false);
	let typed = $state('');
	let errors = $state<Record<string, string>>({});

	async function rename(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		nameError = '';
		if (!name.trim()) {
			nameError = 'Enter a name.';
			return;
		}
		saving = true;
		const result = await api.rename(name.trim());
		saving = false;
		if (result.ok) {
			toast('Server renamed');
			onChanged();
		} else nameError = result.fields.name ?? result.message;
	}

	async function reinstall(given: string) {
		const result = await api.reinstall(given);
		if (result.ok) {
			toast('Reinstall started');
			onChanged();
		}
		return result;
	}

	async function remove() {
		const given = typed.trim();
		if (given !== server.name) {
			errors = { name: 'That is not the name of this server.' };
			return undefined;
		}
		const result = await api.remove(given);
		if (result.ok) {
			toast('The server is being deleted');
			void goto(resolve('/(app)'));
		}
		return result;
	}
</script>

<PageHeader title="Settings" description="The server's name and what happens to it." level={2} />

{#if mayRename}
	<SettingsSection title="Name">
		<form novalidate onsubmit={rename} class="flex flex-col items-start gap-3">
			<TextField label="Server name" bind:value={name} error={nameError} maxlength={64} />
			<Button type="submit" loading={saving}>Rename</Button>
		</form>
	</SettingsSection>
{/if}

{#if server.template.capabilities.includes('minecraft-java') && server.permissions.includes('files.read')}
	<ServerIcon {server} {onFailure} />
{/if}

{#if server.permissions.includes('network.read')}
	<SleepSection {api} {server} {onChanged} />
{/if}

{#if mayImport}
	<ImportSection {api} {server} {watch} />
{/if}

{#if isAdmin}
	<AdminSettings {api} {server} {onChanged} />
	<MoveSection {api} {server} {watch} />
	<CloneSection {api} {server} />
{/if}

{#if mayReinstall}
	<SettingsSection
		title="Reinstall server"
		description="Runs the install script again. Files it creates may be overwritten."
	>
		{#if consoleServer(server).canReinstall}
			<div>
				<Button variant="destructive" onclick={() => (reinstalling = true)}>Reinstall</Button>
			</div>
		{:else}
			<p id="{uid}-why" class="text-[13px] text-text-secondary">
				{changing
					? 'It cannot be reinstalled while a change is under way.'
					: 'Stop the server first. It can be reinstalled while it is off.'}
			</p>
			<div>
				<Button variant="destructive" disabled aria-describedby="{uid}-why">Reinstall</Button>
			</div>
		{/if}
	</SettingsSection>
{/if}

{#if mayDelete}
	<SettingsSection
		title="Delete server"
		description="Deletes the server, its files and all of its backups. This cannot be undone."
	>
		{#if changing}
			<p id="{uid}-held" class="text-[13px] text-text-secondary">
				{isAdmin
					? 'Deleting the server fails the change that is under way.'
					: 'It cannot be deleted while a change is under way.'}
			</p>
		{/if}
		<div>
			<Button
				variant="destructive"
				disabled={changing && !isAdmin}
				aria-describedby={changing ? `${uid}-held` : undefined}
				onclick={() => {
					typed = '';
					deleting = true;
				}}
			>
				Delete server
			</Button>
		</div>
	</SettingsSection>
{/if}

<ReinstallDialog bind:open={reinstalling} name={server.name} {reinstall} />

<FormDialog
	bind:open={deleting}
	bind:errors
	title="Delete {server.name}?"
	description="Its files, databases and schedules are deleted. All of its backups are deleted with it, locked ones included. This cannot be undone."
	action="Delete server"
	destructive
	submit={remove}
>
	<TextField label="Type {server.name} to confirm" mono bind:value={typed} error={errors.name} />
</FormDialog>
