<!--
	Everything that changes files around the list: new, upload and drop, the row menu, acting
	on several, archive jobs and SFTP details.
-->
<script lang="ts">
	import ArchiveIcon from '@lucide/svelte/icons/archive';
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import UploadIcon from '@lucide/svelte/icons/upload';
	import XIcon from '@lucide/svelte/icons/x';
	import { onDestroy, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { FileEntry } from '#lib/api/files.js';
	import type { Job, Result } from '#lib/api/panel.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import { visibleName } from './file-name.svelte';
	import FolderPicker from './folder-picker.svelte';
	import { fileList, focusList, keepFocus } from './focus.js';
	import NameDialog, { type Question } from './name-dialog.svelte';
	import TrashDialog from './trash-dialog.svelte';
	import { join, nameOf, nameProblem, parentOf } from './paths.js';
	import type { FolderRequest, ToolsProps } from './types.js';
	import UploadPanel from './upload-panel.svelte';
	import { Uploads } from './uploads.svelte.js';

	let {
		api,
		server,
		path,
		entries,
		refresh,
		open,
		moved,
		onFailure,
		busy = $bindable(false),
		children
	}: ToolsProps = $props();

	const canWrite = $derived(server.canWrite && !server.blocked);

	let selected = $state.raw(new Set<string>());
	let barHeight = $state(0);
	// Another folder starts with nothing selected, and names that are gone drop out.
	$effect(() => {
		void path;
		untrack(() => (selected = new Set()));
	});
	const chosen = $derived(entries.filter((entry) => selected.has(entry.name)));

	// svelte-ignore state_referenced_locally
	const uploads = new Uploads(
		api,
		() => refresh(),
		(failure) => onFailure(failure)
	);
	onDestroy(() => uploads.stop());
	$effect(() => {
		busy = uploads.busy;
	});

	let question = $state.raw<Question>();
	let folderRequest = $state.raw<FolderRequest>();
	let deleting = $state.raw<string[]>();
	let removing = $state(false);
	/** Delete for good instead of into the trash. */
	let forGood = $state(false);
	let trashOpen = $state(false);
	const toTrash = $derived(Boolean(api.trash) && !forGood);
	$effect(() => {
		if (deleting === undefined) return;
		untrack(() => (forGood = false));
	});
	const folders = $derived(
		new Set(entries.filter((e) => e.kind === 'directory').map((e) => join(path, e.name)))
	);
	let removed = false;
	let picker = $state<HTMLInputElement | null>(null);

	/** Reports a failure and refreshes whatever may have changed all the same. */
	function after<T>(result: Result<T>): Result<T> {
		if (!result.ok) onFailure(result);
		refresh();
		return result;
	}

	function send(files: File[]) {
		if (files.length) uploads.add(path, files);
	}

	function newFile() {
		const folder = path;
		question = {
			title: 'New file',
			label: 'Name',
			value: '',
			action: 'Create',
			check: nameProblem,
			run: async (name) => {
				const target = join(folder, name);
				const result = after(await api.write(target, new Uint8Array(), { create: true }));
				if (result.ok) open(target);
				return result;
			}
		};
	}

	function newFolder() {
		const folder = path;
		question = {
			title: 'New folder',
			label: 'Name',
			value: '',
			action: 'Create',
			check: nameProblem,
			run: async (name) => after(await api.createDirectory(join(folder, name)))
		};
	}

	function rename(entry: FileEntry) {
		const from = join(path, entry.name);
		question = {
			title: 'Rename',
			description: visibleName(entry.name),
			label: 'New name',
			value: entry.name,
			action: 'Rename',
			removesOpener: true,
			check: nameProblem,
			run: async (name) => {
				const to = join(parentOf(from), name);
				if (to === from) return { ok: true, data: undefined };
				const result = after(await api.rename(from, to));
				if (result.ok) moved(from, to);
				return result;
			}
		};
	}

	function move(names: string[]) {
		const folder = path;
		// What is still to be moved, so that a second try leaves out what already went.
		const left = [...names];
		const folders = entries
			.filter((e) => e.kind === 'directory' && names.includes(e.name))
			.map((e) => join(folder, e.name));
		folderRequest = {
			title: names.length === 1 ? 'Move' : `Move ${names.length} items`,
			description:
				names.length === 1 ? visibleName(names[0]) : 'Choose the folder to move them to.',
			action: 'Move',
			start: folder,
			excluded: folders,
			unchanged: {
				path: folder,
				reason: names.length === 1 ? 'It is already here.' : 'They are already here.'
			},
			removesOpener: true,
			run: async (to) => {
				let result: Result<void> = { ok: true, data: undefined };
				// One at a time: the first refusal stops the rest and is shown.
				while (left.length) {
					const [name] = left;
					result = await api.rename(join(folder, name), join(to, name));
					if (!result.ok) {
						if (result.code === 'file_exists') {
							result.message = `Something named ${visibleName(name)} is already there.`;
						}
						break;
					}
					left.shift();
					moved(join(folder, name), join(to, name));
				}
				if (result.ok) selected = new Set();
				return after(result);
			}
		};
	}

	function compress(names: string[]) {
		const folder = path;
		const base = names.length === 1 ? names[0] : 'archive';
		question = {
			title: names.length === 1 ? 'Compress' : `Compress ${names.length} items`,
			description: 'The archive is made in this folder. End the name in .zip or .tar.gz.',
			label: 'Archive name',
			value: `${base}.zip`,
			action: 'Compress',
			// Packing a selection clears it, and with it the bar that asked.
			removesOpener: selected.size > 0,
			check: (value) =>
				nameProblem(value) ??
				(/\.(zip|tar\.gz)$/i.test(value) ? undefined : 'End the name in .zip or .tar.gz.'),
			run: async (name) => {
				const result = await api.compress(
					names.map((entry) => join(folder, entry)),
					join(folder, name)
				);
				if (result.ok) {
					selected = new Set();
					watch(result.data.job, `Compressing into ${visibleName(name)}`);
				} else onFailure(result);
				return result;
			}
		};
	}

	const archive = /\.(zip|tar|tar\.gz|tgz)$/i;

	function extract(entry: FileEntry) {
		const from = join(path, entry.name);
		folderRequest = {
			title: 'Extract',
			description: `${visibleName(entry.name)}. Files of the same name are replaced.`,
			action: 'Extract',
			start: path,
			excluded: [],
			run: async (destination) => {
				const result = await api.extract(from, destination);
				if (result.ok) watch(result.data.job, `Extracting ${visibleName(entry.name)}`);
				else onFailure(result);
				return result;
			}
		};
	}

	async function remove() {
		const paths = deleting;
		if (!paths || removing) return;
		removing = true;
		const trashed = toTrash;
		// The panel takes 1000 at a time.
		let result: Result<void> = { ok: true, data: undefined };
		for (let at = 0; at < paths.length && result.ok; at += 1000) {
			result = await api.remove(paths.slice(at, at + 1000), !trashed);
			if (result.ok) paths.slice(at, at + 1000).forEach((gone) => moved(gone, null));
		}
		removing = false;
		removed = true;
		deleting = undefined;
		selected = new Set();
		if (!result.ok) {
			const full = trashed ? ' If the disk is full, delete for good or empty the trash.' : '';
			toast.error(`Could not delete everything. ${result.message}${full}`);
		}
		after(result);
	}

	// The archive job, which the panel is asked about until it ends or cannot be read.
	const SLOWEST_MS = 5000;
	const READ_TRIES = 5;

	let job = $state.raw<{ job: Job; title: string; problem?: string; retry?: boolean }>();
	let jobCard = $state<HTMLElement | null>(null);
	let poller: Poller | undefined;
	onDestroy(() => poller?.stop());

	function watch(started: Job, title: string) {
		poller?.stop();
		job = { job: started, title };
		let latest = started;
		let wait = 1000;
		let failures = 0;

		/** Shows why the job is no longer followed. */
		function giveUp(problem: string, retry = false) {
			poller?.stop();
			job = { job: latest, title, problem, retry };
			refresh();
		}

		poller = pollWhileVisible(
			async (signal) => {
				const result = await api.job(started.id, signal);
				if (signal.aborted) return;
				if (!result.ok) {
					onFailure(result);
					failures += 1;
					if (result.code === 'not_found' || result.code === 'forbidden') {
						giveUp('The job can no longer be read.');
					} else if (failures >= READ_TRIES) {
						giveUp("Could not read the job's state", true);
					} else wait = 1000 * 2 ** (failures - 1);
					return;
				}
				// Longer each time, from one second again after a failure.
				wait = failures ? 1000 : Math.min(SLOWEST_MS, wait * 1.5);
				failures = 0;
				latest = result.data;
				job = { job: latest, title };
				if (latest.status === 'succeeded') {
					poller?.stop();
					toast(`${title}: done`);
					job = undefined;
					refresh();
				} else if (latest.status === 'failed') giveUp(latest.error || 'It failed.');
			},
			() => wait
		);
	}

	let over = $state(false);
	const carriesFiles = (event: DragEvent) => event.dataTransfer?.types.includes('Files') ?? false;

	function drag(event: DragEvent) {
		if (!carriesFiles(event)) return;
		// Also when nothing may be written, so that the browser does not open the file instead.
		event.preventDefault();
		event.dataTransfer!.dropEffect = canWrite ? 'copy' : 'none';
		over = canWrite;
	}

	function drop(event: DragEvent) {
		if (!carriesFiles(event)) return;
		event.preventDefault();
		over = false;
		if (!canWrite) return;
		const items = [...(event.dataTransfer?.items ?? [])].filter((item) => item.kind === 'file');
		const folders = items.filter((item) => item.webkitGetAsEntry()?.isDirectory);
		if (folders.length) {
			toast.error('Folders cannot be uploaded. Compress them and extract here, or use SFTP.');
		}
		send(
			items
				.filter((item) => !folders.includes(item))
				.map((item) => item.getAsFile())
				.filter((file) => file !== null)
		);
	}
</script>

<svelte:window
	ondragover={drag}
	ondrop={drop}
	ondragleave={(event) => {
		if (!event.relatedTarget) over = false;
	}}
/>

{#snippet toolbar()}
	<div class="flex flex-wrap gap-2">
		{#if server.sftpHref}
			<Button variant="secondary" href={server.sftpHref}>SFTP details</Button>
		{/if}
		{#if api.trash}
			<Button variant="secondary" onclick={() => (trashOpen = true)}>Trash</Button>
		{/if}
		{#if canWrite}
			<DropdownMenu.Root>
				<DropdownMenu.Trigger class={buttonVariants({ variant: 'secondary' })}>
					<PlusIcon aria-hidden="true" />New
				</DropdownMenu.Trigger>
				<DropdownMenu.Content align="end" class="min-w-40">
					<DropdownMenu.Item onSelect={newFile}>New file</DropdownMenu.Item>
					<DropdownMenu.Item onSelect={newFolder}>New folder</DropdownMenu.Item>
				</DropdownMenu.Content>
			</DropdownMenu.Root>
			<Button variant="secondary" onclick={() => picker?.click()}>
				<UploadIcon aria-hidden="true" />Upload
			</Button>
			<input
				bind:this={picker}
				type="file"
				multiple
				class="hidden"
				aria-label="Files to upload"
				onchange={(event) => {
					send([...(event.currentTarget.files ?? [])]);
					event.currentTarget.value = '';
				}}
			/>
		{/if}
	</div>
{/snippet}

{#snippet above()}
	{#if job}
		<section
			bind:this={jobCard}
			tabindex="-1"
			aria-label="Archive job"
			class="flex items-center gap-3 border-border bg-surface py-2 pr-2 pl-4 max-md:border-b md:rounded-lg md:border"
		>
			<ArchiveIcon class="size-4 shrink-0 text-text-tertiary" aria-hidden="true" />
			<div class="flex min-w-0 flex-1 flex-col gap-1.5">
				<div class="flex justify-between gap-3 text-[13px]">
					<span class="truncate" role="status">{job.title}</span>
					<span class="shrink-0 font-mono text-xs text-text-tertiary">
						{job.problem ? '' : job.job.progress === null ? 'Waiting' : `${job.job.progress}%`}
					</span>
				</div>
				{#if job.problem}
					<span class="text-xs wrap-anywhere text-danger" role="alert">
						{visibleName(job.problem)}
					</span>
				{:else}
					<Progress value={job.job.progress ?? 0} aria-label={job.title} />
				{/if}
			</div>
			{#if job.retry}
				<Button
					variant="secondary"
					onclick={() => {
						if (!job) return;
						watch(job.job, job.title);
						// The button is gone with the problem.
						void keepFocus(() => jobCard);
					}}
				>
					Try again
				</Button>
			{/if}
			{#if job.problem}
				<Button
					variant="ghost"
					size="icon-sm"
					aria-label="Dismiss"
					onclick={() => {
						job = undefined;
						void keepFocus(fileList);
					}}
				>
					<XIcon aria-hidden="true" />
				</Button>
			{/if}
		</section>
	{/if}

	<UploadPanel {uploads} />

	{#if chosen.length}
		<div
			role="group"
			aria-label="Selected items"
			bind:offsetHeight={barHeight}
			class="sticky top-0 z-20 flex flex-wrap items-center gap-2 border-border bg-selected py-2 pr-2 pl-4 max-md:border-b md:rounded-lg md:border"
		>
			<span class="mr-auto text-[13px]" role="status">{chosen.length} selected</span>
			{#if canWrite}
				<Button variant="secondary" onclick={() => move(chosen.map((e) => e.name))}>Move</Button>
				<Button variant="secondary" onclick={() => compress(chosen.map((e) => e.name))}>
					Compress
				</Button>
				<Button
					variant="destructive"
					onclick={() => (deleting = chosen.map((e) => join(path, e.name)))}
				>
					Delete
				</Button>
			{/if}
			<Button
				variant="ghost"
				onclick={() => {
					selected = new Set();
					void keepFocus(fileList);
				}}
			>
				Clear
			</Button>
		</div>
	{/if}
{/snippet}

{#snippet menu(entry: FileEntry)}
	{const download = $derived(entry.kind === 'file' || entry.target_kind === 'file')}
	<!-- A name with replacement characters is not the name on disk, so nothing can act on it. -->
	{#if !entry.name.includes('\ufffd') && (canWrite || download)}
		<DropdownMenu.Root>
			<DropdownMenu.Trigger
				aria-label="Actions for {visibleName(entry.name)}"
				class={[buttonVariants({ variant: 'ghost', size: 'icon-sm' }), 'text-text-secondary']}
			>
				<EllipsisIcon aria-hidden="true" />
			</DropdownMenu.Trigger>
			<DropdownMenu.Content align="end" class="min-w-40">
				{#if canWrite}
					<DropdownMenu.Item onSelect={() => rename(entry)}>Rename</DropdownMenu.Item>
					<DropdownMenu.Item onSelect={() => move([entry.name])}>Move</DropdownMenu.Item>
				{/if}
				{#if download}
					<DropdownMenu.Item>
						{#snippet child({ props })}
							<a
								{...props}
								href={api.downloadUrl(join(path, entry.name))}
								download={nameOf(entry.name)}
								data-sveltekit-reload
							>
								Download
							</a>
						{/snippet}
					</DropdownMenu.Item>
				{/if}
				{#if canWrite}
					<DropdownMenu.Item onSelect={() => compress([entry.name])}>Compress</DropdownMenu.Item>
					{#if entry.kind === 'file' && archive.test(entry.name)}
						<DropdownMenu.Item onSelect={() => extract(entry)}>Extract</DropdownMenu.Item>
					{/if}
					<DropdownMenu.Separator />
					<DropdownMenu.Item
						variant="destructive"
						onSelect={() => (deleting = [join(path, entry.name)])}
					>
						Delete
					</DropdownMenu.Item>
				{/if}
			</DropdownMenu.Content>
		</DropdownMenu.Root>
	{/if}
{/snippet}

{@render children({
	toolbar,
	above,
	menu,
	stuck: chosen.length ? barHeight : 0,
	selected: canWrite ? selected : undefined,
	onSelect: (next) => (selected = next)
})}

{#if over}
	<div
		class="pointer-events-none fixed inset-3 z-40 flex items-center justify-center rounded-lg border-2 border-dashed border-copper bg-background/85"
	>
		<p class="flex max-w-full items-center gap-2 px-4 text-sm wrap-anywhere">
			<UploadIcon class="size-4 text-copper" aria-hidden="true" />
			Drop to upload into <span class="font-mono">{visibleName(path)}</span>
		</p>
	</div>
{/if}

<NameDialog bind:question />
<FolderPicker {api} bind:request={folderRequest} />

{#if api.trash}
	<TrashDialog bind:open={trashOpen} api={api.trash} {canWrite} onRestored={refresh} {onFailure} />
{/if}

<AlertDialog.Root
	open={deleting !== undefined}
	onOpenChange={(value) => {
		if (!value) deleting = undefined;
	}}
>
	<AlertDialog.Content
		onCloseAutoFocus={(event) => {
			if (removed) focusList(event);
			removed = false;
		}}
	>
		<AlertDialog.Header>
			<AlertDialog.Title class="wrap-anywhere">
				Delete {deleting?.length === 1
					? visibleName(nameOf(deleting[0]))
					: `${deleting?.length ?? 0} items`}?
			</AlertDialog.Title>
			<AlertDialog.Description>
				{const them = $derived(deleting?.length === 1 ? 'it' : 'them')}
				{const whole = $derived(
					deleting?.some((p) => folders.has(p)) ? ', folders with everything in them' : ''
				)}
				{#if toTrash}
					This moves {them} to the trash of {server.name}{whole}. The trash keeps files for 7 days
					and counts towards the disk limit.
				{:else}
					This removes {them} from {server.name} for good{whole}.
				{/if}
			</AlertDialog.Description>
		</AlertDialog.Header>
		{#if api.trash}
			<label class="flex items-center gap-2 text-[13px] pointer-coarse:min-h-11">
				<Checkbox bind:checked={forGood} />
				Delete for good, without the trash
			</label>
		{/if}
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" loading={removing} onclick={remove}>
				{toTrash ? 'Move to trash' : api.trash ? 'Delete for good' : 'Delete'}
			</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>

<AlertDialog.Root
	open={uploads.conflicts.length > 0}
	onOpenChange={(value) => {
		if (!value) uploads.conflicts.forEach((item) => uploads.remove(item.id));
	}}
>
	<AlertDialog.Content>
		{const conflict = $derived(uploads.conflicts[0])}
		{#if conflict}
			<AlertDialog.Header>
				<AlertDialog.Title>Replace the file?</AlertDialog.Title>
				<AlertDialog.Description>
					<span class="font-mono wrap-anywhere">{visibleName(conflict.path)}</span> already exists.
				</AlertDialog.Description>
			</AlertDialog.Header>
			<AlertDialog.Footer>
				{#if uploads.conflicts.length > 1}
					<Button
						variant="ghost"
						onclick={() => uploads.conflicts.forEach((item) => uploads.replace(item.id))}
					>
						Replace all {uploads.conflicts.length}
					</Button>
				{/if}
				<Button variant="outline" onclick={() => uploads.remove(conflict.id)}>Skip</Button>
				<Button variant="destructive" onclick={() => uploads.replace(conflict.id)}>Replace</Button>
			</AlertDialog.Footer>
		{/if}
	</AlertDialog.Content>
</AlertDialog.Root>
