<!--
	The worlds page of design 9. Backups are of the whole server, and a download is an archive
	made as on the files page.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import DownloadIcon from '@lucide/svelte/icons/download';
	import GlobeIcon from '@lucide/svelte/icons/globe';
	import UploadIcon from '@lucide/svelte/icons/upload';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type { BackupsApi } from '#lib/api/data.js';
	import type { FilesApi } from '#lib/api/files.js';
	import type { GameApi, World } from '#lib/api/game.js';
	import type { Failure, Job, Server } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { fileSize, fullTime } from '#lib/features/files/format.js';
	import { needsOff } from '#lib/features/game/state.js';
	import { newKey } from '#lib/features/servers/new-server.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	interface Props {
		api: GameApi;
		files: FilesApi;
		backups: BackupsApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, files: fileCalls, backups, server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);
	// svelte-ignore state_referenced_locally
	const files = watching(fileCalls, onFailure);

	let worlds = $state.raw<World[]>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	/** An import or an archive that was begun from this page. */
	let task = $state.raw<{ job: Job; what: string; archive?: string }>();
	/** How much of an archive has been sent. */
	let sent = $state<number>();

	let resetting = $state(false);
	let importing = $state(false);
	let target = $state.raw<{ world: World; dimension?: { id: string; name: string } }>();
	let typed = $state('');
	let name = $state('');
	let path = $state('');
	let chosen = $state.raw<File>();
	let errors = $state<Record<string, string>>({});
	let poller: Poller | undefined;

	const may = (permission: Server['permissions'][number]) =>
		server.permissions.includes(permission);
	const why = $derived(needsOff(server));
	const under = (job: Job) => job.status === 'pending' || job.status === 'running';
	const busy = $derived(Boolean(task && under(task.job)));

	async function load(signal?: AbortSignal) {
		// The job first, so that a list asked after it has what the job made.
		const job = task && under(task.job) ? await files.job(task.job.id, signal) : undefined;
		if (job?.ok && task) task = { ...task, job: job.data };
		const list = await api.worlds(signal);
		if (signal?.aborted) return;
		if (list.ok) {
			worlds = list.data;
			failure = undefined;
			stale = '';
		} else if (worlds) stale = list.message;
		else failure = list;
	}

	onMount(() => {
		poller = pollWhileVisible(load, () => (task && under(task.job) ? 2000 : 30_000));
		return () => poller?.stop();
	});

	async function use(world: World) {
		const result = await api.useWorld(world.name);
		if (result.ok) {
			toast('The server plays this world from its next start');
			poller?.now();
		} else toast.error(result.message);
	}

	function openReset(world: World, dimension?: { id: string; name: string }) {
		target = { world, dimension };
		typed = '';
		resetting = true;
	}

	async function reset() {
		if (!target) return undefined;
		if (typed !== target.world.name) {
			errors = { name: 'That is not the name of this world.' };
			return undefined;
		}
		const result = await api.resetWorld({
			path: target.world.path,
			dimension: target.dimension?.id,
			name: typed
		});
		if (result.ok) {
			toast('Moved to the trash');
			poller?.now();
		}
		return result;
	}

	function openImport() {
		name = '';
		path = '';
		chosen = undefined;
		sent = undefined;
		importing = true;
	}

	const archive = /\.(zip|tar|tar\.gz|tgz)$/i;

	async function runImport() {
		const wanted = name.trim();
		let from = path.trim();
		if (!wanted) errors = { name: 'Enter a name for the world.' };
		else if (chosen && !archive.test(chosen.name))
			errors = { file: 'Choose a .zip, .tar, .tar.gz or .tgz file.' };
		else if (!chosen && !from) errors = { file: 'Choose an archive, or name one on the server.' };
		else {
			if (chosen) {
				sent = 0;
				from = `/${chosen.name}`;
				const size = chosen.size || 1;
				const upload = files.upload(from, chosen, false, (bytes) => (sent = (bytes / size) * 100));
				const uploaded = await upload.done;
				sent = undefined;
				if (!uploaded.ok) return uploaded;
				// It is on the server now: sending the form again must not send it again.
				chosen = undefined;
				path = from;
			}
			const result = await api.importWorld(from, wanted);
			if (result.ok) {
				task = { job: result.data.job, what: `Importing ${visibleText(wanted)}` };
				poller?.now();
			}
			return result;
		}
		return undefined;
	}

	/** The world's own folder, and those beside it that hold its dimensions. */
	const folders = (world: World) => [
		...new Set(
			[world.path, ...world.dimensions.map((dimension) => dimension.path)].map(
				(entry) => `/${entry.replace(/^\//, '').split('/')[0]}`
			)
		)
	];

	async function pack(world: World) {
		const destination = `/${world.name}-${Date.now()}.zip`;
		const result = await files.compress(folders(world), destination);
		if (result.ok) {
			const what = `Packing ${visibleText(world.name)}`;
			task = { job: result.data.job, what, archive: destination };
			poller?.now();
		} else toast.error(result.message);
	}

	let backingUp = $state(false);
	async function backUp() {
		backingUp = true;
		const result = await backups.create(`Worlds, ${fullTime.format(Date.now())}`, newKey());
		backingUp = false;
		if (result.ok) toast('Backup started');
		else {
			onFailure(result);
			toast.error(result.message);
		}
	}

	const uid = $props.id();
</script>

<PageHeader title="Worlds" description="Use, reset, import and download worlds." level={2}>
	{#snippet actions()}
		{#if may('backups.create')}
			<Button variant="secondary" loading={backingUp} onclick={backUp}>Back up server</Button>
		{/if}
		{#if may('files.write')}
			<Button variant="secondary" disabled={busy} onclick={openImport}>
				<UploadIcon aria-hidden="true" />Import world
			</Button>
		{/if}
	{/snippet}
</PageHeader>

{#if may('backups.read')}
	<p class="text-[13px] text-text-secondary">
		Backups hold the whole server and are under
		<a class="underline" href={resolve('/(app)/servers/[id]/backups', { id: server.id })}>
			Backups
		</a>.
	</p>
{/if}
{#if may('files.write') && why}
	<p id="{uid}-why" class="text-[13px] text-text-secondary">
		A world can be used or reset only while the server is off. {why}
	</p>
{/if}
{#if stale}
	<p role="status" class="text-[13px] text-warning">Not up to date. {stale}</p>
{/if}

{#if task}
	<div
		role="status"
		class="flex flex-col gap-2 rounded-lg border border-border bg-surface px-4 py-3 text-[13px]"
	>
		{#if under(task.job)}
			<span class="wrap-anywhere">{task.what}</span>
			<Progress value={task.job.progress ?? 0} aria-label={task.what} />
		{:else if task.job.status === 'failed'}
			<span class="text-danger wrap-anywhere">
				{task.what} failed. <UntrustedText text={task.job.error ?? ''} />
			</span>
		{:else if task.archive}
			<span class="wrap-anywhere">
				The archive is ready. It stays among the server’s files until you delete it.
			</span>
			<div>
				<Button size="sm" href={files.downloadUrl(task.archive)} download>
					<DownloadIcon aria-hidden="true" />Download archive
				</Button>
			</div>
		{:else}
			<span class="wrap-anywhere">{task.what}: done.</span>
		{/if}
	</div>
{/if}

<LoadState what="worlds" {failure} loading={!worlds && !failure} onRetry={() => void load()}>
	{#if worlds?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><GlobeIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No worlds yet</h3></Empty.Title>
				<Empty.Description>The server makes one when it first starts.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul aria-label="Worlds" class="flex flex-col gap-3">
			{#each worlds ?? [] as world (world.path)}
				{const label = $derived(visibleText(world.name))}
				<li class="flex flex-col gap-3 rounded-lg border border-border bg-surface px-4 py-3">
					<div class="flex flex-wrap items-center justify-between gap-3">
						<div class="min-w-0">
							<h3 class="flex flex-wrap items-center gap-2 text-sm font-medium wrap-anywhere">
								<UntrustedText text={world.name} />
								{#if world.current}<Pill tone="running" label="In use" />{/if}
							</h3>
							<p class="text-xs text-text-secondary">
								{fileSize(world.size_bytes)}, saved {fullTime.format(Date.parse(world.saved_at))}
								{#if world.version}, version <UntrustedText text={world.version} />{/if}
							</p>
						</div>
						<div class="flex flex-wrap gap-2">
							{#if may('files.write')}
								{#if !world.current}
									<Button
										variant="secondary"
										size="sm"
										disabled={Boolean(why)}
										aria-label="Use {label}"
										aria-describedby={why ? `${uid}-why` : undefined}
										onclick={() => void use(world)}
									>
										Use
									</Button>
								{/if}
								<Button
									variant="secondary"
									size="sm"
									disabled={busy}
									aria-label="Download {label}"
									onclick={() => void pack(world)}
								>
									Download
								</Button>
								<Button
									variant="destructive"
									size="sm"
									disabled={Boolean(why)}
									aria-label="Reset {label}"
									aria-describedby={why ? `${uid}-why` : undefined}
									onclick={() => openReset(world)}
								>
									Reset
								</Button>
							{/if}
						</div>
					</div>
					{#if world.dimensions.length > 0}
						<ul aria-label="Dimensions of {label}" class="divide-y divide-border-subtle">
							{#each world.dimensions as dimension (dimension.id)}
								<li class="flex flex-wrap items-center justify-between gap-3 py-2">
									<div class="min-w-0 text-[13px]">
										<p class="wrap-anywhere"><UntrustedText text={dimension.name} /></p>
										<p class="font-mono text-xs text-text-secondary wrap-anywhere">
											<UntrustedText text={dimension.path} /> · {fileSize(dimension.size_bytes)}
										</p>
									</div>
									{#if may('files.write')}
										<Button
											variant="ghost"
											size="sm"
											disabled={Boolean(why)}
											aria-label="Reset {visibleText(dimension.name)} of {label}"
											aria-describedby={why ? `${uid}-why` : undefined}
											onclick={() => openReset(world, dimension)}
										>
											Reset
										</Button>
									{/if}
								</li>
							{/each}
						</ul>
					{/if}
				</li>
			{/each}
		</ul>
	{/if}
</LoadState>

<FormDialog
	bind:open={resetting}
	bind:errors
	title={target?.dimension
		? `Reset ${visibleText(target.dimension.name)} of ${visibleText(target.world.name)}?`
		: `Reset ${visibleText(target?.world.name ?? '')}?`}
	description="It is moved to the server’s trash, and the game makes a new one at its next start."
	action="Move to trash"
	destructive
	blocked={why}
	submit={reset}
>
	<TextField
		label="Type {visibleText(target?.world.name ?? '')} to confirm"
		mono
		bind:value={typed}
		error={errors.name ?? errors.path}
	/>
</FormDialog>

<FormDialog
	bind:open={importing}
	bind:errors
	title="Import a world"
	description="The archive must hold exactly one folder with a level.dat. It becomes the new world."
	action="Import"
	submit={runImport}
>
	<TextField label="Name of the new world" mono bind:value={name} error={errors.name} />
	<Field.Field>
		<Field.Label for="{uid}-file">Archive from your computer</Field.Label>
		<Input
			id="{uid}-file"
			type="file"
			accept=".zip,.tar,.tar.gz,.tgz"
			aria-invalid={errors.file ? 'true' : undefined}
			onchange={(event) => (chosen = event.currentTarget.files?.[0])}
		/>
		{#if errors.file}<Field.Error>{errors.file}</Field.Error>{/if}
	</Field.Field>
	<TextField
		label="Or an archive already on the server"
		hint="Its path, such as /world.zip"
		mono
		bind:value={path}
		error={errors.path}
	/>
	{#if sent !== undefined}
		<Progress value={sent} aria-label="Uploading the archive" />
	{/if}
</FormDialog>
