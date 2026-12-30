<!--
	The backups page of design 12. It asks the panel through `api`, and asks again every two
	seconds while a backup or a restore is under way.
-->
<script lang="ts">
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import ArchiveIcon from '@lucide/svelte/icons/archive';
	import DownloadIcon from '@lucide/svelte/icons/download';
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import LockIcon from '@lucide/svelte/icons/lock';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type { Backup, BackupSettings, BackupsApi } from '#lib/api/data.js';
	import type { Failure, Job, Server } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { fileSize } from '#lib/features/files/format.js';
	import { newKey } from '#lib/features/servers/new-server.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	interface Props {
		api: BackupsApi;
		server: Server;
		isAdmin: boolean;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, isAdmin, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let backups = $state.raw<Backup[]>();
	let settings = $state.raw<BackupSettings>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	let now = $state(Date.now());
	/** The restore that was begun from this page. */
	let restoring = $state.raw<{ job: Job; name: string }>();

	let target = $state.raw<Backup>();
	let creating = $state(false);
	let renaming = $state(false);
	let restoreOpen = $state(false);
	let deleting = $state(false);
	let showingLog = $state(false);
	let settingsOpen = $state(false);

	let name = $state('');
	let typed = $state('');
	let storageId = $state('');
	let limit = $state('');
	let errors = $state<Record<string, string>>({});
	/** One key for one name, so that sending it again makes nothing new. */
	let sent = { name: '', key: '' };

	let heading = $state<HTMLElement | null>(null);
	let poller: Poller | undefined;

	const may = (permission: Server['permissions'][number]) =>
		server.permissions.includes(permission);
	const offline = $derived(server.status.state === 'unknown');
	const off = $derived(['offline', 'crashed', 'install_failed'].includes(server.status.state));
	const changing = $derived(openChange(server.id) !== undefined);
	const under = (job: Job) => job.status === 'pending' || job.status === 'running';

	async function load(signal?: AbortSignal) {
		const [list, set, job] = await Promise.all([
			api.list(signal),
			api.settings(signal),
			restoring && under(restoring.job) ? api.job(restoring.job.id, signal) : undefined
		]);
		if (signal?.aborted) return;
		now = Date.now();
		if (job?.ok && restoring) {
			restoring = { ...restoring, job: job.data };
			if (job.data.status === 'succeeded') toast(`${restoring.name} restored`);
		}
		const failed = !list.ok ? list : !set.ok ? set : undefined;
		if (list.ok && set.ok) {
			backups = list.data.items;
			settings = set.data;
			failure = undefined;
			stale = '';
		} else if (backups) stale = failed?.message ?? '';
		else failure = failed;
	}

	onMount(() => {
		poller = pollWhileVisible(load, () =>
			backups?.some((backup) => backup.status === 'running') || (restoring && under(restoring.job))
				? 2000
				: 30_000
		);
		return () => poller?.stop();
	});

	const description = $derived.by(() => {
		if (!settings) return 'Copies of the server’s files.';
		if (settings.limit === 0) return 'This server keeps no backups. An admin can raise the limit.';
		return `${settings.used} of ${settings.limit} kept. The oldest unlocked backup is replaced when the limit is reached.`;
	});

	const clock = new Intl.DateTimeFormat('en-GB', {
		hour: '2-digit',
		minute: '2-digit',
		hourCycle: 'h23'
	});
	const day = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short' });
	const dayAndYear = new Intl.DateTimeFormat('en-GB', {
		day: 'numeric',
		month: 'short',
		year: 'numeric'
	});

	function created(backup: Backup): string {
		const at = Date.parse(backup.created_at);
		if (backup.status === 'running') {
			const seconds = Math.max(0, Math.floor((now - at) / 1000));
			return seconds < 90
				? `Started ${seconds} s ago`
				: `Started ${Math.round(seconds / 60)} min ago`;
		}
		const midnight = (time: number) => new Date(time).setHours(0, 0, 0, 0);
		const days = Math.round((midnight(now) - midnight(at)) / 86_400_000);
		const date =
			days === 0
				? 'Today'
				: days === 1
					? 'Yesterday'
					: (new Date(at).getFullYear() === new Date(now).getFullYear() ? day : dayAndYear).format(
							at
						);
		return `${date}, ${clock.format(at)}`;
	}

	function made(backup: Backup): string {
		const how = backup.scheduled ? 'Scheduled' : 'Manual';
		return backup.created_by ? `${how}, by ${visibleText(backup.created_by)}` : how;
	}

	function openCreate() {
		name = '';
		sent = { name: '', key: '' };
		creating = true;
	}

	async function create() {
		const wanted = name.trim();
		if (!wanted) {
			errors = { name: 'Enter a name.' };
			return undefined;
		}
		if (sent.name !== wanted) sent = { name: wanted, key: newKey() };
		const result = await api.create(wanted, sent.key);
		if (result.ok) {
			backups = [
				result.data.backup,
				...(backups ?? []).filter((b) => b.id !== result.data.backup.id)
			];
			toast('Backup started');
			poller?.now();
		} else if (result.code === 'idempotency_mismatch') sent = { name: '', key: '' };
		return result;
	}

	const replace = (next: Backup) =>
		(backups = backups?.map((other) => (other.id === next.id ? next : other)));

	function openRename(backup: Backup) {
		target = backup;
		name = backup.name;
		renaming = true;
	}

	async function rename() {
		if (!name.trim()) {
			errors = { name: 'Enter a name.' };
			return undefined;
		}
		const result = await api.update(target?.id ?? '', { name: name.trim() });
		if (result.ok) replace(result.data);
		return result;
	}

	async function lock(backup: Backup) {
		const result = await api.update(backup.id, { locked: !backup.locked });
		if (result.ok) {
			replace(result.data);
			toast(result.data.locked ? 'Backup locked' : 'Backup unlocked');
		} else toast.error(`Could not change the lock. ${result.message}`);
	}

	async function cancel(backup: Backup) {
		const result = await api.cancel(backup.id);
		if (result.ok) toast('Backup cancelled');
		else if (result.code === 'conflict') toast('It had finished already.');
		else toast.error(`Could not cancel. ${result.message}`);
		poller?.now();
	}

	function openRestore(backup: Backup) {
		target = backup;
		typed = '';
		restoreOpen = true;
	}

	async function restore() {
		if (typed.trim() !== server.name) {
			errors = { name: 'That is not the name of this server.' };
			return undefined;
		}
		const result = await api.restore(target?.id ?? '', server.name);
		if (result.ok) {
			restoring = { job: result.data.job, name: visibleText(target?.name ?? '') };
			poller?.now();
		}
		return result;
	}

	function openSettings() {
		storageId = settings?.storage?.id ?? '';
		limit = String(settings?.limit ?? '');
		settingsOpen = true;
	}

	/** What may be chosen, and what is chosen even where the viewer could not choose it. */
	const choices = $derived.by(() => {
		const list = settings?.choices ?? [];
		const current = settings?.storage;
		return current && !list.some((choice) => choice.id === current.id) ? [current, ...list] : list;
	});

	async function saveSettings() {
		if (!settings) return undefined;
		const body: { storage_id?: string | null; limit?: number } = {};
		if (storageId !== (settings.storage?.id ?? '')) body.storage_id = storageId || null;
		if (isAdmin && limit.trim() !== String(settings.limit)) {
			const number = Number(limit.trim());
			if (!limit.trim() || !Number.isInteger(number) || number < 0 || number > 100) {
				errors = { limit: 'A whole number from 0 to 100.' };
				return undefined;
			}
			body.limit = number;
		}
		if (Object.keys(body).length === 0) return { ok: true as const, data: settings };
		const result = await api.saveSettings(body);
		if (result.ok) {
			settings = result.data;
			toast('Backup settings saved');
		}
		return result;
	}

	const columns = '@3xl:grid-cols-[minmax(0,1.6fr)_5rem_minmax(0,1.1fr)_minmax(0,1fr)_9rem_17rem]';
	const label = 'mr-1.5 text-text-tertiary @3xl:sr-only';
</script>

{#snippet actions()}
	{#if may('backups.settings')}
		<Button variant="secondary" disabled={!settings} onclick={openSettings}>Backup settings</Button>
	{/if}
	{#if may('backups.create')}
		<Button
			disabled={!settings || offline || changing || settings.limit === 0}
			onclick={openCreate}
		>
			<PlusIcon aria-hidden="true" />Create backup
		</Button>
	{/if}
{/snippet}

<div bind:this={heading} tabindex="-1" class="outline-none">
	<PageHeader title="Backups" {description} {actions} level={2} />
</div>

{#if offline}
	<Alert.Root>
		<Alert.Title>The node is offline</Alert.Title>
		<Alert.Description>
			Backups cannot be made, restored or downloaded until it is back.
		</Alert.Description>
	</Alert.Root>
{/if}
{#if restoring}
	<Alert.Root variant={restoring.job.status === 'failed' ? 'destructive' : 'default'}>
		<Alert.Title class="wrap-anywhere">
			{#if under(restoring.job)}
				Restoring {restoring.name}{restoring.job.progress === null
					? ''
					: `, ${restoring.job.progress}%`}
			{:else if restoring.job.status === 'failed'}
				Restoring {restoring.name} failed
			{:else}
				{restoring.name} was restored
			{/if}
		</Alert.Title>
		<Alert.Description class="wrap-anywhere">
			{#if under(restoring.job)}
				The server cannot be started or changed until this has finished.
			{:else if restoring.job.status === 'failed'}
				<UntrustedText text={restoring.job.error ?? 'No reason was given.'} />
			{:else}
				The server holds what the backup held, and is off.
			{/if}
		</Alert.Description>
	</Alert.Root>
{/if}
{#if stale}
	<p class="text-[13px] text-warning" role="status">Could not refresh. {stale}</p>
{/if}

<LoadState
	what="backups"
	{failure}
	loading={!backups}
	onRetry={() => {
		failure = undefined;
		poller?.now();
	}}
>
	{#if backups?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><ArchiveIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No backups yet</h3></Empty.Title>
				<Empty.Description>A backup holds every file of the server.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<div class="@container overflow-hidden rounded-lg border border-border bg-surface">
			<div
				class="hidden gap-4 border-b border-border px-4 py-2.5 text-xs text-text-secondary @3xl:grid {columns}"
				aria-hidden="true"
			>
				<span>Backup</span><span>Size</span><span>Created</span><span>Stored in</span>
				<span>Status</span>
			</div>
			<ul aria-label="Backups">
				{#each backups ?? [] as backup (backup.id)}
					{const shown = $derived(visibleText(backup.name))}
					<li
						class="grid grid-cols-2 items-center gap-x-4 gap-y-3 border-b border-border px-4 py-3.5 text-[13px] last:border-0 {columns}"
					>
						<div class="col-span-2 flex min-w-0 flex-col @3xl:col-span-1">
							<span class="flex items-center gap-1.5 text-sm font-medium">
								<span class="min-w-0 wrap-anywhere"><UntrustedText text={backup.name} /></span>
								{#if backup.locked}<LockIcon
										class="size-3.5 shrink-0 text-warning"
										aria-hidden="true"
									/>{/if}
							</span>
							<span class="text-xs wrap-anywhere text-text-secondary">
								{made(backup)}{backup.locked ? '. Locked' : ''}
							</span>
						</div>
						<div class="font-mono">
							<span class={label}>Size </span>{backup.size_bytes === null ||
							backup.status !== 'complete'
								? '–'
								: fileSize(backup.size_bytes)}
						</div>
						<div class="text-text-secondary">
							<span class={label}>Created </span>{created(backup)}
						</div>
						<div class="min-w-0 wrap-anywhere text-text-secondary">
							<span class={label}>Stored in </span>
							{#if backup.storage}<UntrustedText text={backup.storage.name} />{:else}Local disk{/if}
						</div>
						<div>
							{#if backup.status === 'running'}
								<div class="flex flex-col gap-1.5">
									<span class="flex justify-between gap-2">
										<span>Backing up</span>
										{#if backup.progress !== null}<span>{backup.progress}%</span>{/if}
									</span>
									<Progress
										value={backup.progress ?? 0}
										max={100}
										aria-label="Progress of {shown}"
									/>
								</div>
							{:else if backup.status === 'failed'}
								<Pill tone="danger" label="Failed" />
							{:else}
								<Pill tone="running" label="Complete" />
							{/if}
						</div>
						<div class="col-span-2 flex flex-wrap items-center justify-end gap-2 @3xl:col-span-1">
							{#if backup.status === 'running'}
								{#if may('backups.create')}
									<Button variant="secondary" onclick={() => cancel(backup)}>
										Cancel<span class="sr-only"> {shown}</span>
									</Button>
								{/if}
							{:else}
								{#if backup.log}
									<Button
										variant="secondary"
										onclick={() => {
											target = backup;
											showingLog = true;
										}}
									>
										View log<span class="sr-only"> of {shown}</span>
									</Button>
								{/if}
								{#if backup.status === 'complete' && may('backups.restore')}
									<Button
										variant="secondary"
										disabled={offline || changing}
										onclick={() => openRestore(backup)}
									>
										Restore<span class="sr-only"> {shown}</span>
									</Button>
								{/if}
								{#if backup.status === 'complete' && may('backups.download') && !offline}
									<Button
										variant="ghost"
										size="icon"
										href={api.downloadHref(backup.id)}
										download
										aria-label="Download {shown}"
									>
										<DownloadIcon aria-hidden="true" />
									</Button>
								{/if}
								{#if may('backups.delete')}
									<DropdownMenu.Root>
										<DropdownMenu.Trigger
											aria-label="Actions for {shown}"
											class={buttonVariants({ variant: 'ghost', size: 'icon' })}
										>
											<EllipsisIcon aria-hidden="true" />
										</DropdownMenu.Trigger>
										<DropdownMenu.Content align="end" class="min-w-40">
											<DropdownMenu.Item onSelect={() => openRename(backup)}>
												Rename
											</DropdownMenu.Item>
											<DropdownMenu.Item onSelect={() => lock(backup)}>
												{backup.locked ? 'Unlock' : 'Lock'}
											</DropdownMenu.Item>
											<DropdownMenu.Separator />
											<DropdownMenu.Item
												variant="destructive"
												disabled={backup.locked}
												onSelect={() => {
													target = backup;
													deleting = true;
												}}
											>
												{backup.locked ? 'Delete (unlock first)' : 'Delete'}
											</DropdownMenu.Item>
										</DropdownMenu.Content>
									</DropdownMenu.Root>
								{/if}
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		</div>
	{/if}
</LoadState>

<FormDialog
	bind:open={creating}
	bind:errors
	title="Create backup"
	description="Every file of the server is copied. It may keep running."
	action="Create backup"
	submit={create}
>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />
</FormDialog>

<FormDialog bind:open={renaming} bind:errors title="Rename backup" action="Save" submit={rename}>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />
</FormDialog>

<FormDialog
	bind:open={restoreOpen}
	bind:errors
	title="Restore {visibleText(target?.name ?? '')}?"
	description="The server will hold exactly what this backup holds. Files made since are lost. The server must be off."
	action="Restore"
	destructive
	blocked={off ? undefined : 'Stop the server first.'}
	submit={restore}
>
	<TextField label="Type {server.name} to confirm" mono bind:value={typed} error={errors.name} />
</FormDialog>

<FormDialog
	bind:open={settingsOpen}
	bind:errors
	title="Backup settings"
	description="A change is for later backups. Those already made stay where they are."
	action="Save"
	submit={saveSettings}
>
	<SelectField label="Store new backups in" bind:value={storageId} error={errors.storage_id}>
		<option value="">The node’s own disk</option>
		{#each choices as choice (choice.id)}
			<option value={choice.id}>{visibleText(choice.name)}</option>
		{/each}
	</SelectField>
	<TextField
		label="Backups kept"
		type="number"
		bind:value={limit}
		error={errors.limit}
		disabled={!isAdmin}
		hint={isAdmin ? 'From 0 to 100.' : 'Only an admin can change the limit.'}
	/>
</FormDialog>

<Dialog.Root bind:open={showingLog}>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[640px]">
		<Dialog.Header>
			<Dialog.Title class="pr-8 wrap-anywhere">
				Log of {visibleText(target?.name ?? '')}
			</Dialog.Title>
			<Dialog.Description>
				{target?.status === 'failed' ? 'Why it failed.' : 'What to know about this backup.'}
			</Dialog.Description>
		</Dialog.Header>
		<ul class="flex flex-col rounded-md border border-border bg-well p-3 font-mono text-xs">
			{#each (target?.log ?? '').split('\n') as line, index (index)}
				<li class="wrap-anywhere"><UntrustedText text={line} /></li>
			{/each}
		</ul>
	</Dialog.Content>
</Dialog.Root>

<ConfirmDialog
	bind:open={deleting}
	title="Delete {visibleText(target?.name ?? '')}?"
	description="The backup is removed from where it is stored. This cannot be undone."
	action="Delete backup"
	run={async () => {
		const result = await api.remove(target?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		backups = backups?.filter((other) => other.id !== target?.id);
		toast('Backup deleted');
		poller?.now();
	}}
	focusAfter={() => heading}
/>
