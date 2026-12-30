<!--
	The body of the files page: where you are, the folder tree, the list of the folder and the
	open files. The folder and the file on screen are in the address, so that back and reload work.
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
	import { toast } from 'svelte-sonner';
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
	import FileTabs, { type Tab } from './file-tabs.svelte';
	import FileTree from './file-tree.svelte';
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
	/** The file an address shows. */
	function fileOf(query: Pick<URLSearchParams, 'get'>): string | null {
		const value = query.get('file');
		const clean = value === null ? '/' : cleanPath(value);
		return clean === '/' ? null : clean;
	}
	const file = $derived(fileOf(page.url.searchParams));

	const phone = new MediaQuery('(max-width: 767.98px)');
	// Below xl there is no room beside the list, so an open file takes its place.
	const narrow = new MediaQuery('(max-width: 1279.98px)');
	// The folder tree needs room beside the list or the editor.
	const wide = new MediaQuery('(min-width: 1024px)');
	// Below this the tree, the list and the editor together leave the list too little for dates.
	const roomy = new MediaQuery('(min-width: 1536px)');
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

	// Each open file keeps its editor, so this many files of up to 2 MB at most.
	const MAX_OPEN = 10;
	let tabs = $state<Tab[]>([]);
	/** The tab last pressed. A file renamed to a deleted one's name leaves two tabs of one path. */
	let pressed = $state<number>();
	let lastId = 0;
	const active = $derived(
		tabs.find((tab) => tab.id === pressed && tab.path === file) ??
			tabs.find((tab) => tab.path === file && !tab.gone) ??
			tabs.find((tab) => tab.path === file)
	);

	// Whatever put a file in the address opens its tab.
	$effect.pre(() => {
		const current = file;
		if (current === null) return;
		untrack(() => {
			if (tabs.some((tab) => tab.path === current)) return;
			tabs.push({ id: ++lastId, path: current, dirty: false, gone: false });
		});
	});

	const tabButton = () =>
		document.querySelector<HTMLElement>('[data-file-tabs] [aria-current]') ??
		document.querySelector<HTMLElement>('[data-file-tabs] button');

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
			void keepFocus(
				() =>
					document.querySelector<HTMLElement>(
						'[data-active-pane] [aria-label="Back to the list"]'
					) ?? tabButton()
			);
		}
		shownFile = current;
	});

	const unsaved = $derived(tabs.filter((tab) => tab.dirty));
	let busy = $state(false);
	/** Where the person was going when something would have been lost. */
	let pending = $state.raw<URL>();
	let leaving = false;
	let confirmed = false;

	beforeNavigate((navigation) => {
		if (leaving) return;
		const to = navigation.to?.url;
		// Another folder or file of this page loses nothing, as every tab stays.
		if (!navigation.willUnload && to && to.pathname === page.url.pathname) {
			const next = fileOf(to.searchParams);
			if (next && tabs.length >= MAX_OPEN && !tabs.some((tab) => tab.path === next)) {
				navigation.cancel();
				toast.error(`${MAX_OPEN} files are open, the most at once. Close one to open another.`);
			}
			return;
		}
		if (!unsaved.length && !busy) return;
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

	function show(tab: Tab) {
		pressed = tab.id;
		if (tab.path !== file) open(tab.path);
	}

	/** The tab whose closing is being asked about. */
	let closing = $state.raw<Tab>();

	async function closeTab(tab: Tab) {
		const at = tabs.findIndex((other) => other.id === tab.id);
		if (at < 0) return;
		const shown = active?.id === tab.id;
		tabs.splice(at, 1);
		if (shown) {
			const next = tabs[at] ?? tabs[at - 1];
			pressed = next?.id;
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			await goto(address(path, next?.path ?? null), { reset: false });
		}
		void keepFocus(() => tabButton() ?? fileList());
	}

	/** The closing of a tab that the dialog started. */
	let discarding: Promise<void> | undefined;

	/**
	 * Keeps the tabs in step with a rename, move or deletion (`to` is null). A renamed file
	 * takes its tab along. A deleted one closes it, unless that would lose unsaved text.
	 */
	function moved(from: string, to: string | null) {
		tree?.moved(from, to);
		const affected = (of: string) => of === from || of.startsWith(`${from}/`);
		const shown = active;
		if (to === null) {
			for (const tab of tabs) if (affected(tab.path) && tab.dirty) tab.gone = true;
			tabs = tabs.filter((tab) => tab.dirty || !affected(tab.path));
		} else {
			const renamed = tabs.filter((tab) => !tab.gone && affected(tab.path));
			const taken = new Set(renamed.map((tab) => to + tab.path.slice(from.length)));
			// A tab left over from whatever had the new path before shows a file that is not there.
			tabs = tabs.filter((tab) => renamed.includes(tab) || tab.dirty || !taken.has(tab.path));
			for (const tab of renamed) tab.path = to + tab.path.slice(from.length);
		}
		if (!shown || !affected(file ?? '') || (to === null && shown.dirty)) return;
		if (to !== null && shown.gone) return;
		pressed = shown.id;
		const target = to === null ? null : shown.path;
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		void goto(address(path, target), { replace: true, reset: false });
	}

	let tree = $state<FileTree>();

	/** Back from the editor to the list. The tab stays. */
	async function backToList() {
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

		{#snippet openFiles()}
			<FileTabs
				{tabs}
				activeId={active?.id}
				onShow={show}
				onClose={(tab) => (tab.dirty ? (closing = tab) : void closeTab(tab))}
			/>
		{/snippet}

		<!-- Above the list while no file is on screen, so that unsaved text stays in sight. -->
		{#if !file && tabs.length}
			{@render openFiles()}
		{/if}

		<!-- With a file open the row is what is left of the screen, and the list scrolls in it. -->
		<div
			class={[
				'flex flex-col md:gap-4 lg:flex-row',
				covered && !phone.current
					? 'min-h-100 flex-1 basis-0'
					: covered
						? 'min-h-0 flex-1'
						: file
							? 'xl:min-h-130 xl:flex-1 xl:basis-0'
							: 'min-h-0'
			]}
		>
			{#if wide.current && !(server.blocked === 'offline' && failed)}
				<!-- Beside an open file it is as high as the row. Else it stays as the page scrolls. -->
				<div
					class={[
						'w-52 shrink-0 overflow-auto rounded-lg border border-border bg-surface',
						!file && 'sticky max-h-svh self-start'
					]}
					style:top={file ? undefined : `${parts.stuck ?? 0}px`}
				>
					<FileTree
						bind:this={tree}
						{api}
						{listing}
						{blocked}
						current={file}
						onOpen={open}
						{onFailure}
					/>
				</div>
			{/if}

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
						file ? 'xl:flex-[1_1_360px] xl:overflow-auto' : 'flex-1'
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
									dates={!file || narrow.current || roomy.current}
								/>
							{/key}
						{/if}
					{/if}
				</section>
			{/if}

			<!--
				Every open file keeps its editor. Off the screen rather than not drawn, which would
				lose how far each is scrolled.
			-->
			{#if tabs.length}
				<div
					class={[
						'flex min-h-0 min-w-0 flex-col md:gap-2',
						!file
							? 'pointer-events-none invisible fixed top-0 left-0 h-100 w-100 overflow-hidden'
							: covered
								? 'flex-1'
								: 'xl:flex-[1.4_1_420px]'
					]}
				>
					{#if file}
						{@render openFiles()}
					{/if}
					<div class="grid min-h-0 flex-1 grid-cols-1 grid-rows-1">
						{#each tabs as tab (tab.id)}
							{const shown = $derived(tab.id === active?.id)}
							<div
								data-active-pane={shown ? true : undefined}
								inert={!shown}
								class={[
									'col-start-1 row-start-1 flex min-h-0 min-w-0 flex-col',
									!shown && 'invisible'
								]}
							>
								<EditorPane
									{api}
									path={tab.path}
									{canWrite}
									running={server.running}
									active={shown}
									bind:dirty={tab.dirty}
									bind:gone={tab.gone}
									onBack={covered ? backToList : undefined}
									level={covered && phone.current ? 1 : 2}
									onSaved={() => void load()}
									{onFailure}
								/>
							</div>
						{/each}
					</div>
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
	<!-- After Leave, focus is placed once the other page is there. -->
	<AlertDialog.Content
		onCloseAutoFocus={(event) => {
			if (confirmed) event.preventDefault();
			confirmed = false;
		}}
	>
		<AlertDialog.Header>
			<AlertDialog.Title>
				{unsaved.length ? 'Leave without saving?' : 'Stop the uploads?'}
			</AlertDialog.Title>
			<AlertDialog.Description>
				{#if unsaved.length}
					Your changes to
					{#each unsaved as tab, at (tab.id)}
						{at ? ', ' : ''}<span class="font-mono wrap-anywhere">
							{visibleName(nameOf(tab.path))}
						</span>
					{/each}
					are not saved and will be lost.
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

<AlertDialog.Root
	open={closing !== undefined}
	onOpenChange={(value) => {
		if (!value) closing = undefined;
	}}
>
	<AlertDialog.Content
		onCloseAutoFocus={(event) => {
			const closed = discarding;
			if (!closed) return;
			discarding = undefined;
			event.preventDefault();
			// On a phone the list is drawn only once the address no longer names the file.
			void closed
				.then(tick)
				.then(() => (tabButton() ?? fileList())?.focus({ preventScroll: true }));
		}}
	>
		<AlertDialog.Header>
			<AlertDialog.Title>Close without saving?</AlertDialog.Title>
			<AlertDialog.Description>
				Your changes to <span class="font-mono wrap-anywhere">
					{closing ? visibleName(nameOf(closing.path)) : ''}
				</span> are not saved and will be lost.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button
				variant="destructive"
				onclick={() => {
					const tab = closing;
					discarding = tab && closeTab(tab);
					closing = undefined;
				}}
			>
				Close file
			</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
