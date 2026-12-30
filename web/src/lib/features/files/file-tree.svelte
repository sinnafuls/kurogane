<!--
	The folders of the server as a tree, each listed when it is opened. Arrow keys, Home and End
	move through it as in any tree; Enter opens a folder or a file.
-->
<script lang="ts">
	import ChevronRightIcon from '@lucide/svelte/icons/chevron-right';
	import FileIcon from '@lucide/svelte/icons/file';
	import FileQuestionIcon from '@lucide/svelte/icons/file-question-mark';
	import FolderIcon from '@lucide/svelte/icons/folder';
	import { tick, untrack } from 'svelte';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import type { Directory, FileEntry, FilesApi } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import FileName, { visibleName } from './file-name.svelte';
	import { join, parentOf } from './paths.js';

	interface Props {
		api: FilesApi;
		/** The listing the list shows, taken over so that the tree agrees with it. */
		listing: Directory | undefined;
		/** Why nothing can be changed. The folders are listed again when it ends. */
		blocked: string | undefined;
		/** The path of the file on screen. */
		current: string | null;
		onOpen: (path: string) => void;
		onFailure: (failure: Failure) => void;
	}

	let { api, listing, blocked, current, onOpen, onFailure }: Props = $props();

	interface Folder {
		entries?: FileEntry[];
		truncated?: boolean;
		loading?: boolean;
		failed?: boolean;
	}

	const folders = new SvelteMap<string, Folder>();
	const expanded = new SvelteSet<string>();
	/** Which answer counts, for a folder asked about again before it answered. */
	const asked = new Map<string, number>();

	async function load(path: string) {
		const turn = (asked.get(path) ?? 0) + 1;
		asked.set(path, turn);
		folders.set(path, { ...folders.get(path), loading: true, failed: false });
		const result = await api.list(path);
		if (asked.get(path) !== turn) return;
		if (result.ok) {
			folders.set(path, { entries: result.data.entries, truncated: result.data.truncated });
		} else {
			folders.set(path, { failed: true });
			onFailure(result);
		}
	}

	$effect(() => {
		void api;
		void blocked;
		untrack(() => {
			void load('/');
			for (const path of expanded) void load(path);
		});
	});

	$effect(() => {
		const shown = listing;
		if (!shown) return;
		untrack(() => {
			asked.set(shown.path, (asked.get(shown.path) ?? 0) + 1);
			folders.set(shown.path, { entries: shown.entries, truncated: shown.truncated });
		});
	});

	/** Something was renamed, moved or deleted (`to` is null). */
	export function moved(from: string, to: string | null) {
		for (const path of [...folders.keys()]) {
			if (path !== from && !path.startsWith(`${from}/`)) continue;
			folders.delete(path);
			asked.delete(path);
			if (!expanded.delete(path) || to === null) continue;
			const now = to + path.slice(from.length);
			expanded.add(now);
			void load(now);
		}
		for (const path of new Set([parentOf(from), ...(to === null ? [] : [parentOf(to)])])) {
			if (folders.has(path)) void load(path);
		}
	}

	// shortcut: at most 500 entries of a folder are drawn; upgrade when people need the tree for
	// folders larger than that, by drawing only the rows on screen as the list does.
	const SHOWN = 500;
	const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

	const kindOf = (entry: FileEntry) => (entry.kind === 'symlink' ? entry.target_kind : entry.kind);

	interface Row {
		path: string;
		name: string;
		kind: 'directory' | 'file' | 'other';
		level: number;
		position: number;
		size: number;
	}

	const rows = $derived.by(() => {
		const out: Row[] = [];
		const add = (folder: string, level: number) => {
			const entries = [...(folders.get(folder)?.entries ?? [])]
				.sort(
					(a, b) =>
						Number(kindOf(b) === 'directory') - Number(kindOf(a) === 'directory') ||
						collator.compare(a.name, b.name)
				)
				.slice(0, SHOWN);
			entries.forEach((entry, at) => {
				const found = kindOf(entry);
				const kind = found === 'directory' || found === 'file' ? found : 'other';
				const path = join(folder, entry.name);
				out.push({ path, name: entry.name, kind, level, position: at + 1, size: entries.length });
				if (kind === 'directory' && expanded.has(path)) add(path, level + 1);
			});
		};
		add('/', 1);
		return out;
	});

	/** What an opened folder has to say besides its entries. */
	function note(path: string): string {
		const folder = folders.get(path);
		if (!expanded.has(path) || !folder) return '';
		if (folder.failed) return 'Not listed';
		if (!folder.entries) return 'Loading';
		if (folder.entries.length === 0) return 'Empty';
		return folder.truncated || folder.entries.length > SHOWN ? 'Not all shown' : '';
	}

	const root = $derived(folders.get('/'));

	let tree = $state<HTMLElement | null>(null);
	let held = $state<string>();
	// One item is in the tab order: the one last used, or else the first.
	const reachable = $derived(rows.some((row) => row.path === held) ? held : rows[0]?.path);

	async function focus(at: number) {
		const row = rows[at];
		if (!row) return;
		held = row.path;
		await tick();
		tree?.querySelectorAll<HTMLElement>('[role="treeitem"]')[at]?.focus();
	}

	function toggle(path: string, open = !expanded.has(path)) {
		if (!open) expanded.delete(path);
		else {
			expanded.add(path);
			void load(path);
		}
	}

	function choose(row: Row) {
		held = row.path;
		if (row.kind === 'directory') toggle(row.path);
		else if (row.kind === 'file') onOpen(row.path);
	}

	function onkeydown(event: KeyboardEvent, row: Row, at: number) {
		if (event.ctrlKey || event.metaKey || event.altKey) return;
		const open = row.kind === 'directory' && expanded.has(row.path);
		if (event.key === 'ArrowDown') void focus(at + 1);
		else if (event.key === 'ArrowUp') void focus(at - 1);
		else if (event.key === 'Home') void focus(0);
		else if (event.key === 'End') void focus(rows.length - 1);
		else if (event.key === 'Enter' || event.key === ' ') choose(row);
		else if (event.key === 'ArrowRight') {
			if (open) {
				if (rows[at + 1]?.level === row.level + 1) void focus(at + 1);
			} else if (row.kind === 'directory') toggle(row.path, true);
		} else if (event.key === 'ArrowLeft') {
			if (open) toggle(row.path, false);
			else void focus(rows.findIndex((other) => other.path === parentOf(row.path)));
		} else return;
		event.preventDefault();
	}
</script>

{#if rows.length}
	<div bind:this={tree} role="tree" aria-label="Folder tree" class="p-1">
		{#each rows as row, at (row.path)}
			{const open = $derived(row.kind === 'directory' && expanded.has(row.path))}
			<div
				role="treeitem"
				tabindex={row.path === reachable ? 0 : -1}
				aria-level={row.level}
				aria-setsize={row.size}
				aria-posinset={row.position}
				aria-expanded={row.kind === 'directory' ? open : undefined}
				aria-selected={row.path === current}
				aria-disabled={row.kind === 'other' ? 'true' : undefined}
				title={visibleName(row.name)}
				class={[
					'flex h-7 cursor-pointer items-center gap-1.5 rounded-sm pr-2 text-[13px] -outline-offset-2 hover:bg-raised pointer-coarse:h-11',
					row.path === current && 'bg-raised font-semibold'
				]}
				style:padding-left="{row.level * 12 - 8}px"
				onclick={() => choose(row)}
				onfocus={() => (held = row.path)}
				onkeydown={(event) => onkeydown(event, row, at)}
			>
				<span class="size-3 shrink-0 text-text-tertiary">
					{#if row.kind === 'directory'}
						<ChevronRightIcon class={['size-3', open && 'rotate-90']} aria-hidden="true" />
					{/if}
				</span>
				<span class={['shrink-0', row.path === current ? 'text-copper' : 'text-text-tertiary']}>
					{#if row.kind === 'directory'}
						<FolderIcon class="size-4" aria-hidden="true" />
					{:else if row.kind === 'file'}
						<FileIcon class="size-4" aria-hidden="true" />
					{:else}
						<FileQuestionIcon class="size-4" aria-hidden="true" />
					{/if}
				</span>
				<span class="min-w-0 flex-1 truncate"><FileName name={row.name} /></span>
				{#if note(row.path)}
					<span class="shrink-0 text-xs font-normal text-text-tertiary">{note(row.path)}</span>
				{/if}
			</div>
		{/each}
	</div>
	{#if root?.truncated || (root?.entries?.length ?? 0) > SHOWN}
		<p class="px-3 py-2 text-xs text-text-tertiary">Not all entries are shown.</p>
	{/if}
{:else}
	<p class="px-3 py-2 text-xs text-text-tertiary">
		{root?.failed ? 'The tree could not be loaded.' : root?.entries ? 'No files' : 'Loading'}
	</p>
{/if}
