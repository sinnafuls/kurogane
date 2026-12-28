<!--
	Chooses a folder of the server, for Move and Extract. Only folders are listed, one level at a
	time, and a new one can be made on the way.
-->
<script lang="ts">
	import ChevronRightIcon from '@lucide/svelte/icons/chevron-right';
	import FolderIcon from '@lucide/svelte/icons/folder';
	import { tick, untrack } from 'svelte';
	import type { Directory, FileEntry } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import FileName, { visibleName } from './file-name.svelte';
	import { focusList } from './focus.js';
	import { join, nameProblem } from './paths.js';
	import type { PickerProps } from './types.js';

	let { api, request = $bindable() }: PickerProps = $props();

	const uid = $props.id();

	let path = $state('/');
	let listing = $state.raw<Directory>();
	let failed = $state.raw<Failure>();
	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let naming = $state(false);
	let name = $state('');
	let nameError = $state('');
	let creating = $state(false);
	let list = $state<HTMLElement | null>(null);
	let input = $state<HTMLInputElement | null>(null);
	let newButton = $state<HTMLButtonElement | null>(null);
	let controller: AbortController | undefined;
	let removed = false;

	async function load(folder: string) {
		controller?.abort();
		const own = new AbortController();
		controller = own;
		path = folder;
		listing = undefined;
		failed = undefined;
		message = '';
		naming = false;
		const result = await api.list(folder, own.signal);
		if (own.signal.aborted) return;
		if (result.ok) listing = result.data;
		else failed = result;
	}

	/** Goes to another folder. The button that was pressed is gone, so the list takes focus. */
	async function show(folder: string) {
		void load(folder);
		await tick();
		list?.focus();
	}

	$effect(() => {
		const asked = request;
		untrack(() => {
			controller?.abort();
			pending = false;
			creating = false;
			if (asked) void load(asked.start);
		});
	});

	const isFolder = (entry: FileEntry) =>
		entry.kind === 'directory' || entry.target_kind === 'directory';
	const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
	const folders = $derived(
		(listing?.entries ?? []).filter(isFolder).sort((a, b) => collator.compare(a.name, b.name))
	);
	const crumbs = $derived(
		path
			.split('/')
			.filter(Boolean)
			.map((part, index, parts) => ({
				name: part,
				path: `/${parts.slice(0, index + 1).join('/')}`
			}))
	);
	const unchanged = $derived(
		request?.unchanged?.path === path ? request.unchanged.reason : undefined
	);

	async function askName() {
		naming = true;
		name = '';
		nameError = '';
		await tick();
		input?.focus();
	}

	async function stopNaming() {
		naming = false;
		await tick();
		newButton?.focus();
	}

	async function create(event: SubmitEvent) {
		event.preventDefault();
		if (creating) return;
		nameError = nameProblem(name) ?? '';
		if (nameError) return;
		creating = true;
		const asked = request;
		const target = join(path, name);
		const result = await api.createDirectory(target);
		creating = false;
		if (request !== asked) return;
		if (result.ok) await show(target);
		else {
			nameError =
				result.code === 'file_exists'
					? 'Something with that name is already there.'
					: (result.fields.path ?? result.message);
		}
	}

	async function choose() {
		const asked = request;
		if (!asked || pending) return;
		pending = true;
		message = '';
		const result = await asked.run(path);
		pending = false;
		if (request !== asked) return;
		if (result.ok) {
			removed = asked.removesOpener ?? false;
			request = undefined;
		} else {
			message = result.fields.to ?? result.fields.path ?? result.message;
			attempt += 1;
		}
	}
</script>

{#snippet crumb(label: string, target: string, current: boolean)}
	{#if current}
		<span
			class="inline-flex min-h-7 items-center text-text pointer-coarse:min-h-11"
			aria-current="location"
		>
			<FileName name={label} />
		</span>
	{:else}
		<button
			type="button"
			class="inline-flex min-h-7 items-center rounded-sm hover:text-text pointer-coarse:min-h-11 pointer-coarse:min-w-11"
			onclick={() => void show(target)}
		>
			<FileName name={label} />
		</button>
	{/if}
{/snippet}

<Dialog.Root
	open={request !== undefined}
	onOpenChange={(open) => {
		if (!open) request = undefined;
	}}
>
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] grid-cols-1 overflow-y-auto"
		onEscapeKeydown={(event) => {
			// The first press leaves the name field.
			if (!naming) return;
			event.preventDefault();
			void stopNaming();
		}}
		onCloseAutoFocus={(event) => {
			if (removed) focusList(event);
			removed = false;
		}}
	>
		<Dialog.Header>
			<Dialog.Title>{request?.title}</Dialog.Title>
			<Dialog.Description class="wrap-anywhere">{request?.description}</Dialog.Description>
		</Dialog.Header>

		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}

		<nav aria-label="Destination" class="min-w-0 font-mono text-[13px] text-text-secondary">
			<ol class="flex flex-wrap items-center gap-x-2">
				<li aria-hidden="true">/</li>
				<li>{@render crumb('server root', '/', crumbs.length === 0)}</li>
				{#each crumbs as part, index (part.path)}
					<li aria-hidden="true">/</li>
					<li class="min-w-0 wrap-anywhere">
						{@render crumb(part.name, part.path, index === crumbs.length - 1)}
					</li>
				{/each}
			</ol>
		</nav>

		<div
			bind:this={list}
			tabindex="-1"
			role="group"
			aria-label="Folders in {visibleName(path)}"
			aria-busy={!listing && !failed}
			class="h-56 overflow-y-auto rounded-md border border-border bg-surface"
		>
			{#if failed}
				<div class="flex h-full flex-col items-center justify-center gap-3 p-4 text-center">
					<p class="text-[13px]" role="alert">{failed.message}</p>
					<Button variant="secondary" onclick={() => void show(path)}>Retry</Button>
				</div>
			{:else if !listing}
				<span class="sr-only" role="status">Loading the folder</span>
				{#each ['w-24', 'w-32', 'w-20', 'w-28'] as width (width)}
					<div class="flex h-10 items-center gap-2.5 px-3" aria-hidden="true">
						<Skeleton class="size-4" />
						<Skeleton class={['h-3', width]} />
					</div>
				{/each}
			{:else}
				{#if listing.truncated}
					<p class="border-b border-border px-3 py-2 text-xs text-warning">
						This folder has too many entries to list them all, so some folders may be missing.
					</p>
				{/if}
				{#if folders.length === 0}
					<p class="p-4 text-center text-[13px] text-text-secondary">No folders in here.</p>
				{:else}
					<ul>
						{#each folders as folder (folder.name)}
							{const full = $derived(join(path, folder.name))}
							{const moving = $derived(request?.excluded.includes(full) ?? false)}
							<li class="border-b border-border-subtle last:border-b-0 [content-visibility:auto]">
								<button
									type="button"
									disabled={moving}
									class="flex min-h-10 w-full items-center gap-2.5 px-3 text-left text-[13px] -outline-offset-2 enabled:hover:bg-raised disabled:text-text-tertiary pointer-coarse:min-h-11"
									onclick={() => void show(full)}
								>
									<FolderIcon class="size-4 shrink-0 text-text-tertiary" aria-hidden="true" />
									<span class="min-w-0 flex-1 truncate"><FileName name={folder.name} /></span>
									{#if moving}
										<span class="text-xs">Being moved</span>
									{:else}
										<ChevronRightIcon class="size-4 text-text-tertiary" aria-hidden="true" />
									{/if}
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			{/if}
		</div>

		{#if naming}
			<form novalidate onsubmit={create}>
				<Field.Field>
					<Field.Label for="{uid}-name">New folder name</Field.Label>
					<div class="flex flex-wrap gap-2">
						<Input
							bind:ref={input}
							bind:value={name}
							id="{uid}-name"
							autocomplete="off"
							autocapitalize="none"
							autocorrect="off"
							spellcheck={false}
							class="min-w-40 flex-1 font-mono"
							aria-invalid={nameError ? 'true' : undefined}
							aria-describedby={nameError ? `${uid}-error` : undefined}
						/>
						<Button type="submit" variant="secondary" loading={creating}>Create</Button>
						<Button variant="ghost" onclick={stopNaming}>Back</Button>
					</div>
					{#if nameError}
						<Field.Error id="{uid}-error">{nameError}</Field.Error>
					{/if}
				</Field.Field>
			</form>
		{:else}
			<div>
				<Button bind:ref={newButton} variant="ghost" disabled={!listing} onclick={askName}>
					New folder
				</Button>
			</div>
		{/if}

		{#if unchanged}
			<p class="text-xs text-text-tertiary" role="status">{unchanged}</p>
		{/if}
		<Dialog.Footer>
			<Button variant="outline" onclick={() => (request = undefined)}>Cancel</Button>
			<Button loading={pending} disabled={!listing || !!unchanged} onclick={choose}>
				{request?.action}
			</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
