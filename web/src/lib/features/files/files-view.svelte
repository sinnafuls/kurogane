<!--
	The body of the files page: where you are, the list of the folder and the open file. The
	folder and the file are in the address, so that back and reload work.
-->
<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';
	import FolderOpenIcon from '@lucide/svelte/icons/folder-open';
	import LockIcon from '@lucide/svelte/icons/lock';
	import LoaderCircleIcon from '@lucide/svelte/icons/loader-circle';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import ServerOffIcon from '@lucide/svelte/icons/server-off';
	import { tick, untrack, type Component } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import type { Directory, FileEntry, FilesApi } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import EditorPane from './editor-pane.svelte';
	import FileList from './file-list.svelte';
	import FileName, { visibleName } from './file-name.svelte';
	import { fileList, keepFocus } from './focus.js';
	import { cleanPath, join, nameOf, parentOf } from './paths.js';
	import type { FilesServer, ListParts, ToolsProps } from './types.js';

	interface Props {
		api: FilesApi;
		server: FilesServer;
		/** Uploads, the menus, selection and SFTP details. */
		tools?: Component<ToolsProps, object, 'busy'>;
		onFailure: (failure: Failure) => void;
	}

	let { api, server, tools: Tools, onFailure }: Props = $props();

	const path = $derived(cleanPath(page.url.searchParams.get('path')));
	const file = $derived.by(() => {
		const value = page.url.searchParams.get('file');
		const clean = value === null ? '/' : cleanPath(value);
		return clean === '/' ? null : clean;
	});

	const phone = new MediaQuery('(max-width: 767.98px)');
	// Below xl there is no room beside the list, so an open file takes its place.
	const narrow = new MediaQuery('(max-width: 1279.98px)');
	const covered = $derived(Boolean(Tools) && narrow.current && file !== null);

	const canWrite = $derived(server.canWrite && !server.blocked);
	// Its own signal: `server` is a new object after every poll.
	const blocked = $derived(server.blocked);

	/** This page's address with another folder or file. */
	function address(folder: string, open: string | null): string {
		const query = new URLSearchParams(page.url.search);
		if (folder === '/') query.delete('path');
		else query.set('path', folder);
		if (open === null) query.delete('file');
		else query.set('file', open);
		const search = query.toString().replaceAll('%2F', '/');
		return search ? `${page.url.pathname}?${search}` : page.url.pathname;
	}

	function hrefOf(entry: FileEntry): string | undefined {
		const kind = entry.kind === 'symlink' ? entry.target_kind : entry.kind;
		const full = join(path, entry.name);
		if (kind === 'directory') return address(full, file);
		if (kind === 'file') return address(path, full);
		return undefined;
	}

	let listing = $state.raw<Directory>();
	let failed = $state.raw<Failure>();
	let loading = $state(true);
	let controller: AbortController | undefined;

	async function load() {
		controller?.abort();
		const own = new AbortController();
		controller = own;
		const folder = path;
		// A refresh keeps the list on screen; another folder does not show this one's.
		if (listing?.path !== folder) listing = undefined;
		loading = true;
		const result = await api.list(folder, own.signal);
		if (own.signal.aborted) return;
		loading = false;
		if (result.ok) {
			listing = { ...result.data, path: folder };
			failed = undefined;
		} else {
			failed = result;
			listing = undefined;
			onFailure(result);
		}
	}

	// Listed again when the folder changes and when the node or an install is done.
	$effect(() => {
		void path;
		void api;
		void blocked;
		untrack(() => void load());
		return () => controller?.abort();
	});

	const openName = $derived(file && parentOf(file) === path ? nameOf(file) : undefined);

	const crumbs = $derived(
		path
			.split('/')
			.filter(Boolean)
			.map((name, index, parts) => ({ name, path: `/${parts.slice(0, index + 1).join('/')}` }))
	);

	// Following a folder removes the link that had focus, so focus moves to the list.
	let region = $state<HTMLElement | null>(null);
	let shownPath: string | undefined;
	$effect(() => {
		const current = path;
		if (shownPath !== undefined && shownPath !== current) {
			void tick().then(() => {
				if (document.activeElement === document.body) region?.focus({ preventScroll: true });
			});
		}
		shownPath = current;
	});

	// Where the file takes the place of the list, the link that opened it is gone.
	let shownFile: string | null | undefined;
	$effect(() => {
		const current = file;
		if (current && shownFile !== undefined && shownFile !== current) {
			void keepFocus(() => document.querySelector<HTMLElement>('[aria-label="Back to the list"]'));
		}
		shownFile = current;
	});

	let dirty = $state(false);
	let busy = $state(false);
	/** Where the person was going when something would have been lost. */
	let pending = $state.raw<URL>();
	let leaving = false;
	let confirmed = false;

	beforeNavigate((navigation) => {
		if (leaving) return;
		const to = navigation.to?.url;
		const samePage = to?.pathname === page.url.pathname;
		const losesText = dirty && !(samePage && to?.searchParams.get('file') === file);
		const losesUploads = busy && !samePage;
		if (!losesText && !losesUploads) return;
		navigation.cancel();
		// Closing or reloading the tab gets the browser's own question.
		if (!navigation.willUnload && to) pending = to;
	});

	async function leave() {
		const to = pending;
		pending = undefined;
		if (!to) return;
		leaving = true;
		confirmed = true;
		try {
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			await goto(to);
			void keepFocus(
				() => fileList() ?? document.querySelector<HTMLElement>('[aria-label="Editor"]')
			);
		} finally {
			leaving = false;
		}
	}

	function open(target: string) {
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(address(path, target), { reset: false });
	}

	function moved(from: string, to: string | null) {
		if (!file || (file !== from && !file.startsWith(`${from}/`))) return;
		const target = to === null ? null : to + file.slice(from.length);
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(address(path, target), { replace: true, reset: false });
	}

	async function closeFile() {
		const name = file ? nameOf(file) : '';
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		await goto(address(path, null), { reset: false });
		await tick();
		if (file) return;
		const link = [...(region?.querySelectorAll('a') ?? [])].find(
			(a) => a.title === visibleName(name)
		);
		(link ?? region)?.focus();
	}
</script>

{#snippet body(parts: ListParts)}
	<div
		class={[
			'flex flex-1 flex-col md:gap-4 md:px-6 md:pt-4 md:pb-6',
			covered && phone.current && 'h-svh'
		]}
		data-sveltekit-reset="false"
	>
		{#if !covered}
			<div
				class="flex flex-wrap items-center justify-between gap-3 max-md:border-b max-md:border-border max-md:px-4 max-md:py-2"
			>
				<nav aria-label="Folder" class="min-w-0 font-mono text-[13px] text-text-secondary">
					<ol class="flex flex-wrap items-center gap-x-2">
						<li aria-hidden="true">/</li>
						<li>
							{#if crumbs.length}
								<a
									href={address('/', file)}
									class="inline-flex items-center rounded-sm hover:text-text pointer-coarse:min-h-11"
								>
									server root
								</a>
							{:else}
								<span class="text-text" aria-current="location">server root</span>
							{/if}
						</li>
						{#each crumbs as crumb, index (crumb.path)}
							<li aria-hidden="true">/</li>
							<li class="min-w-0 wrap-anywhere">
								{#if index < crumbs.length - 1}
									<a
										href={address(crumb.path, file)}
										class="inline-flex items-center rounded-sm hover:text-text pointer-coarse:min-h-11 pointer-coarse:min-w-11"
									>
										<FileName name={crumb.name} />
									</a>
								{:else}
									<span class="text-text" aria-current="location">
										<FileName name={crumb.name} />
									</span>
								{/if}
							</li>
						{/each}
					</ol>
				</nav>
				{@render parts.toolbar?.()}
			</div>
		{/if}

		{#if server.blocked === 'offline'}
			<Alert.Root class="max-md:m-3 max-md:w-auto">
				<ServerOffIcon aria-hidden="true" />
				<Alert.Title>The node is offline</Alert.Title>
				<Alert.Description>Files cannot be read or changed until it is back.</Alert.Description>
			</Alert.Root>
		{:else if server.blocked === 'installing'}
			<Alert.Root class="max-md:m-3 max-md:w-auto">
				<LoaderCircleIcon class="animate-spin motion-reduce:animate-none" aria-hidden="true" />
				<Alert.Title>The server is being installed</Alert.Title>
				<Alert.Description>
					Files can be read, but not changed until the install has finished.
				</Alert.Description>
			</Alert.Root>
		{:else if !server.canWrite && !covered}
			<Alert.Root class="max-md:m-3 max-md:w-auto">
				<LockIcon aria-hidden="true" />
				<Alert.Title>Read only</Alert.Title>
				<Alert.Description>
					Your access to this server does not include changing its files.
				</Alert.Description>
			</Alert.Root>
		{/if}

		{#if !covered}
			{@render parts.above?.()}
		{/if}

		<!-- With a file open the row is what is left of the screen, and the list scrolls in it. -->
		<div
			class={[
				'flex flex-col md:gap-4 xl:flex-row',
				covered && !phone.current
					? 'min-h-100 flex-1 basis-0'
					: covered
						? 'min-h-0 flex-1'
						: file
							? 'xl:min-h-130 xl:flex-1 xl:basis-0'
							: 'min-h-0'
			]}
		>
			<!-- While the node is offline the notice above says all there is to say. -->
			{#if !covered && !(server.blocked === 'offline' && failed)}
				<section
					bind:this={region}
					data-file-list
					tabindex="-1"
					aria-label="Files"
					aria-busy={loading}
					class={[
						'min-w-0 bg-surface md:rounded-lg md:border md:border-border',
						// Beside a file the list scrolls on its own. Else the page scrolls, and the
						// table heading sticks to the screen.
						file ? 'xl:flex-[1_1_440px] xl:overflow-auto' : 'flex-1'
					]}
				>
					{#if failed}
						<Empty.Root role="alert">
							<Empty.Header>
								<Empty.Media variant="icon">
									<OctagonXIcon aria-hidden="true" />
								</Empty.Media>
								<Empty.Title><h2>Could not list this folder</h2></Empty.Title>
								<Empty.Description>
									{failed.code === 'not_found'
										? 'There is no such folder, or you do not have access to it.'
										: failed.message}
								</Empty.Description>
							</Empty.Header>
							<Empty.Content>
								<Button variant="secondary" onclick={() => void load()}>Retry</Button>
							</Empty.Content>
						</Empty.Root>
					{:else if !listing}
						<div class="flex flex-col" aria-hidden="true">
							<div class="h-9 border-b border-border"></div>
							{#each ['w-24', 'w-32', 'w-20', 'w-28', 'w-36', 'w-24', 'w-40', 'w-28'] as width, at (at)}
								<div class="flex h-[42px] items-center gap-2.5 border-b border-border-subtle px-4">
									<Skeleton class="size-4" />
									<Skeleton class={['h-3', width]} />
								</div>
							{/each}
						</div>
						<span class="sr-only" role="status">Loading the folder</span>
					{:else}
						{#if listing.truncated}
							<p class="border-b border-border px-4 py-2 text-[13px] text-warning">
								This folder has more than {listing.entries.length.toLocaleString('en-GB')} entries. Only
								that many are listed; use SFTP to reach the others.
							</p>
						{/if}
						{#if listing.entries.length === 0}
							<Empty.Root>
								<Empty.Header>
									<Empty.Media variant="icon">
										<FolderOpenIcon aria-hidden="true" />
									</Empty.Media>
									<Empty.Title><h2>This folder is empty</h2></Empty.Title>
								</Empty.Header>
							</Empty.Root>
						{:else}
							{#key listing.path}
								<FileList
									entries={listing.entries}
									{hrefOf}
									{openName}
									selected={parts.selected}
									onSelect={parts.onSelect}
									menu={parts.menu}
									top={file && !narrow.current ? 0 : parts.stuck}
								/>
							{/key}
						{/if}
					{/if}
				</section>
			{/if}

			{#if file}
				<div
					class={['flex min-h-0 min-w-0 flex-col', covered ? 'flex-1' : 'xl:flex-[1.2_1_480px]']}
				>
					{#key file}
						<EditorPane
							{api}
							path={file}
							{canWrite}
							running={server.running}
							bind:dirty
							onBack={covered ? closeFile : undefined}
							level={covered && phone.current ? 1 : 2}
							onSaved={() => void load()}
							{onFailure}
						/>
					{/key}
				</div>
			{/if}
		</div>
	</div>
{/snippet}

{#if Tools}
	<Tools
		{api}
		{server}
		{path}
		entries={listing?.entries ?? []}
		refresh={() => void load()}
		{open}
		{moved}
		{onFailure}
		bind:busy
	>
		{#snippet children(parts)}
			{@render body(parts)}
		{/snippet}
	</Tools>
{:else}
	{@render body({})}
{/if}

<AlertDialog.Root
	open={pending !== undefined}
	onOpenChange={(value) => {
		if (!value) pending = undefined;
	}}
>
	<!-- After Leave, focus is placed once the other page or file is there. -->
	<AlertDialog.Content
		onCloseAutoFocus={(event) => {
			if (confirmed) event.preventDefault();
			confirmed = false;
		}}
	>
		<AlertDialog.Header>
			<AlertDialog.Title>{dirty ? 'Leave without saving?' : 'Stop the uploads?'}</AlertDialog.Title>
			<AlertDialog.Description>
				{#if dirty && file}
					Your changes to <span class="font-mono wrap-anywhere">{visibleName(nameOf(file))}</span> are
					not saved and will be lost.
				{:else}
					Leaving this page cancels the uploads that have not finished.
				{/if}
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Stay</AlertDialog.Cancel>
			<Button variant="destructive" onclick={leave}>Leave</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
