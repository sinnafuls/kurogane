<!--
	One directory as a table: folders first, sortable, and only the rows near the screen are
	drawn, so that 10,000 entries stay usable.
-->
<script lang="ts">
	import ArrowDownIcon from '@lucide/svelte/icons/arrow-down';
	import ArrowUpIcon from '@lucide/svelte/icons/arrow-up';
	import FileIcon from '@lucide/svelte/icons/file';
	import FolderIcon from '@lucide/svelte/icons/folder';
	import FileQuestionIcon from '@lucide/svelte/icons/file-question-mark';
	import LinkIcon from '@lucide/svelte/icons/link';
	import type { Snippet } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import type { FileEntry } from '#lib/api/files.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import FileName, { visibleName } from './file-name.svelte';
	import { fileSize, fullTime, modified } from './format.js';

	interface Props {
		entries: FileEntry[];
		/** Where an entry leads, or nothing when it cannot be opened. */
		hrefOf: (entry: FileEntry) => string | undefined;
		/** The name of the open file, when it is in this directory. */
		openName?: string;
		/** Names of the selected entries. Left out, nothing can be selected. */
		selected?: Set<string>;
		onSelect?: (selected: Set<string>) => void;
		/** A menu at the end of each row. */
		menu?: Snippet<[FileEntry]>;
		/** Where the heading sticks, below whatever else does. */
		top?: number;
		/** Left out where the list is too narrow for names and dates. */
		dates?: boolean;
	}

	let {
		entries,
		hrefOf,
		openName,
		selected,
		onSelect,
		menu,
		top = 0,
		dates = true
	}: Props = $props();

	type Column = 'name' | 'size' | 'modified';

	let sort = $state<{ by: Column; descending: boolean }>({ by: 'name', descending: false });
	const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });

	const isFolder = (entry: FileEntry) =>
		entry.kind === 'directory' || entry.target_kind === 'directory';

	const sorted = $derived.by(() => {
		const rows = entries.map((entry) => ({ entry, at: Date.parse(entry.modified_at) }));
		const way = sort.descending ? -1 : 1;
		rows.sort((a, b) => {
			const folders = Number(isFolder(b.entry)) - Number(isFolder(a.entry));
			if (folders) return folders;
			let order = 0;
			if (sort.by === 'size') order = a.entry.size_bytes - b.entry.size_bytes;
			else if (sort.by === 'modified') order = a.at - b.at;
			return (order || collator.compare(a.entry.name, b.entry.name)) * way;
		});
		return rows;
	});

	function sortBy(by: Column) {
		sort = { by, descending: sort.by === by ? !sort.descending : by !== 'name' };
	}

	let now = $state(Date.now());
	$effect(() => {
		const timer = setInterval(() => (now = Date.now()), 30_000);
		return () => clearInterval(timer);
	});

	const OVERSCAN = 20;
	let body = $state<HTMLElement | null>(null);
	let first = $state(0);
	let count = $state(60);
	let rowHeight = $state(42);

	// Measured against the window, which serves both a list that scrolls in its own frame and
	// a phone page that scrolls as a whole.
	function measure() {
		if (!body) return;
		const row = body.querySelector<HTMLElement>('tr[data-row]');
		if (row?.offsetHeight) rowHeight = row.offsetHeight;
		const above = -body.getBoundingClientRect().top;
		first = Math.max(0, Math.floor(above / rowHeight) - OVERSCAN);
		count = Math.ceil(window.innerHeight / rowHeight) + 2 * OVERSCAN;
	}

	$effect(() => {
		void sorted.length;
		measure();
		window.addEventListener('scroll', measure, { capture: true, passive: true });
		window.addEventListener('resize', measure);
		return () => {
			window.removeEventListener('scroll', measure, { capture: true });
			window.removeEventListener('resize', measure);
		};
	});

	const start = $derived(Math.min(first, Math.max(0, sorted.length - count)));
	/** The row with focus stays drawn however far it is scrolled, or focus would be lost. */
	let held = $state<string>();
	const drawn = $derived.by(() => {
		const end = Math.min(sorted.length, start + count);
		const indexes = Array.from({ length: end - start }, (_, i) => start + i);
		const at = held === undefined ? -1 : sorted.findIndex((row) => row.entry.name === held);
		if (at >= 0 && at < start) indexes.unshift(at);
		else if (at >= end) indexes.push(at);
		let last = -1;
		const rows = indexes.map((index) => {
			const gap = index - last - 1;
			last = index;
			return { ...sorted[index], index, gap };
		});
		return { rows, after: sorted.length - last - 1 };
	});

	const allSelected = $derived(
		!!selected && entries.length > 0 && entries.every((e) => selected.has(e.name))
	);

	function toggle(name: string, on: boolean) {
		const next = new Set(selected);
		if (on) next.add(name);
		else next.delete(name);
		onSelect?.(next);
	}

	// Size and date are hidden on a phone. A spacer spanning them would bring the columns back.
	const phone = new MediaQuery('(max-width: 767.98px)');
	const columns = $derived(
		(phone.current ? 1 : dates ? 3 : 2) + (selected ? 1 : 0) + (menu ? 1 : 0)
	);

	function note(entry: FileEntry): string {
		if (entry.kind === 'symlink') return entry.target_kind === null ? 'Broken link' : 'Link';
		return entry.kind === 'other' ? 'Cannot be opened' : '';
	}

	function rowClick(event: MouseEvent) {
		if ((event.target as HTMLElement).closest('a, button, label, [role="checkbox"]')) return;
		(event.currentTarget as HTMLElement).querySelector('a')?.click();
	}
</script>

{#snippet heading(by: Column, label: string, width: string)}
	<th
		scope="col"
		aria-sort={sort.by === by ? (sort.descending ? 'descending' : 'ascending') : undefined}
		class={[width, 'px-2 font-medium first:pl-2', by !== 'name' && 'max-md:hidden']}
	>
		<button
			type="button"
			class="flex h-9 items-center gap-1 rounded-sm px-2 -outline-offset-2 hover:text-text pointer-coarse:h-11 pointer-coarse:min-w-11"
			onclick={() => sortBy(by)}
		>
			{label}
			{#if sort.by === by && (by !== 'name' || sort.descending)}
				{#if sort.descending}
					<ArrowDownIcon class="size-3" aria-hidden="true" />
				{:else}
					<ArrowUpIcon class="size-3" aria-hidden="true" />
				{/if}
			{/if}
		</button>
	</th>
{/snippet}

<table
	class="w-full table-fixed border-separate border-spacing-0"
	style:--stuck="{top}px"
	aria-rowcount={sorted.length + 1}
	data-selecting={selected?.size ? true : undefined}
>
	<caption class="sr-only">Files in this folder</caption>
	<thead class="text-[11px] text-text-tertiary">
		<tr
			class="sticky top-(--stuck) z-10 bg-surface text-left [&>th]:border-b [&>th]:border-border [&>th:first-child]:rounded-tl-lg [&>th:last-child]:rounded-tr-lg"
		>
			{#if selected}
				<th scope="col" class="w-11 bg-surface pl-4">
					<span class="reveal">
						<Checkbox
							checked={allSelected}
							indeterminate={!allSelected && selected.size > 0}
							aria-label="Select all"
							onCheckedChange={(on) => onSelect?.(new Set(on ? entries.map((e) => e.name) : []))}
						/>
					</span>
				</th>
			{/if}
			{@render heading('name', 'Name', 'w-auto bg-surface')}
			{@render heading('size', 'Size', 'w-[20%] bg-surface')}
			{#if dates}
				{@render heading('modified', 'Modified', 'w-[28%] bg-surface')}
			{/if}
			{#if menu}
				<th scope="col" class="w-12 bg-surface"><span class="sr-only">Actions</span></th>
			{/if}
		</tr>
	</thead>
	<tbody
		bind:this={body}
		onfocusin={(event) =>
			(held = (event.target as HTMLElement).closest<HTMLElement>('tr[data-row]')?.dataset.name)}
		onfocusout={(event) => {
			if (!body?.contains(event.relatedTarget as Node | null)) held = undefined;
		}}
	>
		{#each drawn.rows as { entry, at, index, gap } (entry.name)}
			{const href = $derived(hrefOf(entry))}
			{const open = $derived(entry.name === openName)}
			<!-- The name is the link; a click elsewhere in the row follows it too. -->
			<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
			{#if gap > 0}
				<tr aria-hidden="true"><td colspan={columns} style:height="{gap * rowHeight}px"></td></tr>
			{/if}
			<tr
				data-row
				data-name={entry.name}
				aria-rowindex={index + 2}
				onclick={rowClick}
				class={[
					'h-[42px] hover:bg-raised pointer-coarse:h-13 [&>*]:border-b [&>*]:border-border-subtle',
					(open || selected?.has(entry.name)) && 'bg-raised',
					href && 'cursor-pointer'
				]}
			>
				{#if selected}
					<td class="pl-4">
						<span class="reveal">
							<Checkbox
								checked={selected.has(entry.name)}
								aria-label="Select {visibleName(entry.name)}"
								onCheckedChange={(on) => toggle(entry.name, on === true)}
							/>
						</span>
					</td>
				{/if}
				<th scope="row" class="px-4 text-left font-normal">
					<span class="flex min-w-0 items-center gap-2.5">
						<span class={['shrink-0', open ? 'text-copper' : 'text-text-tertiary']}>
							{#if entry.kind === 'symlink'}
								<LinkIcon class="size-4" aria-hidden="true" />
							{:else if entry.kind === 'directory'}
								<FolderIcon class="size-4" aria-hidden="true" />
							{:else if entry.kind === 'file'}
								<FileIcon class="size-4" aria-hidden="true" />
							{:else}
								<FileQuestionIcon class="size-4" aria-hidden="true" />
							{/if}
						</span>
						<svelte:element
							this={href ? 'a' : 'span'}
							{href}
							aria-current={open ? 'true' : undefined}
							title={visibleName(entry.name)}
							class="flex min-w-0 flex-1 flex-col justify-center rounded-sm pointer-coarse:min-h-11"
						>
							<span class={['truncate leading-5', open && 'font-semibold']}>
								{#if isFolder(entry) && href}<span class="sr-only">Folder </span>{/if}<FileName
									name={entry.name}
								/>
							</span>
							<span class="truncate text-xs text-text-tertiary md:hidden">
								{note(entry) ||
									[entry.kind === 'file' ? fileSize(entry.size_bytes) : '', modified(at, now)]
										.filter(Boolean)
										.join(' · ')}
							</span>
						</svelte:element>
						{#if note(entry)}
							<span class="shrink-0 text-xs text-text-tertiary max-md:hidden">{note(entry)}</span>
						{/if}
					</span>
				</th>
				<td class="px-4 font-mono text-xs text-text-secondary max-md:hidden">
					{entry.kind === 'file' ? fileSize(entry.size_bytes) : '–'}
				</td>
				{#if dates}
					<td class="truncate px-4 text-xs text-text-secondary max-md:hidden">
						<time datetime={entry.modified_at} title={fullTime.format(at)}>
							{modified(at, now)}
						</time>
					</td>
				{/if}
				{#if menu}
					<td class="pr-2 text-right"><span class="reveal">{@render menu(entry)}</span></td>
				{/if}
			</tr>
		{/each}
		{#if drawn.after > 0}
			<tr aria-hidden="true">
				<td colspan={columns} style:height="{drawn.after * rowHeight}px"></td>
			</tr>
		{/if}
	</tbody>
</table>

<style>
	/* A row reached by keyboard is not left under what sticks to the top. */
	tbody :global(:is(a, button)) {
		scroll-margin-top: calc(var(--stuck) + 3rem);
	}

	/*
	 * With a mouse on a wide screen, the checkboxes and row menus show on the row being used.
	 * Only transparent, so they keep their place and stay reachable by keyboard.
	 */
	@media (hover: hover) and (pointer: fine) and (width >= 48rem) {
		.reveal {
			opacity: 0;
		}

		tr:hover .reveal,
		tr:focus-within .reveal,
		tr:has(:global([aria-expanded='true'])) .reveal,
		table[data-selecting] .reveal {
			opacity: 1;
		}
	}
</style>
