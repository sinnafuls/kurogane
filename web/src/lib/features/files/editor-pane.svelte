<!--
	One open file: loading, the editor, saving, and why a file cannot be edited. One stays
	mounted for each tab, which keeps its text, history, cursor and ETag.
-->
<script lang="ts">
	import ChevronLeftIcon from '@lucide/svelte/icons/chevron-left';
	import DownloadIcon from '@lucide/svelte/icons/download';
	import FileWarningIcon from '@lucide/svelte/icons/file-exclamation-point';
	import SearchIcon from '@lucide/svelte/icons/search';
	import { onDestroy, tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { FilesApi } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import type { CodeEditor } from './code-editor.js';
	import FileName, { visibleName } from './file-name.svelte';
	import { keepFocus } from './focus.js';
	import { nameOf } from './paths.js';
	import { decodeText, EDIT_LIMIT, encodeText, type TextFile } from './text-file.js';

	interface Props {
		api: FilesApi;
		path: string;
		canWrite: boolean;
		/** Shows the hint that the game reads its files when it starts. */
		running: boolean;
		/** Whether this is the file on screen. */
		active: boolean;
		dirty?: boolean;
		/** Deleted while it had unsaved changes. Saving then asks first. */
		gone?: boolean;
		/** Closes the file. Given only where the editor covers the list. */
		onBack?: () => void;
		onSaved?: () => void;
		/** 1 where this is the only heading on the screen. */
		level?: 1 | 2;
		onFailure: (failure: Failure) => void;
	}

	let {
		api,
		path,
		canWrite,
		running,
		active,
		dirty = $bindable(false),
		gone = $bindable(false),
		onBack,
		onSaved,
		level = 2,
		onFailure
	}: Props = $props();

	type Phase = 'loading' | 'ready' | 'too_large' | 'binary' | 'error';

	let phase = $state<Phase>('loading');
	let message = $state('');
	let saving = $state(false);
	let conflict = $state(false);
	let line = $state(1);
	let column = $state(1);
	let host = $state<HTMLElement | null>(null);
	let pane = $state<HTMLElement | null>(null);

	let editor: CodeEditor | undefined;
	let file: TextFile | undefined;
	let etag: string | null = null;
	let controller: AbortController | undefined;
	/** Counts edits, so that typing during a save leaves the file marked as unsaved. */
	let edits = 0;

	const name = $derived(nameOf(path));

	function close() {
		controller?.abort();
		editor?.destroy();
		editor = undefined;
		dirty = false;
	}
	onDestroy(close);

	async function load() {
		close();
		phase = 'loading';
		conflict = false;
		const own = new AbortController();
		controller = own;
		const [result, module] = await Promise.all([
			api.read(path, EDIT_LIMIT, own.signal),
			import('./code-editor.js').catch(() => undefined)
		]);
		if (own.signal.aborted) return;
		if (!result.ok || !module) {
			message = result.ok ? 'The editor could not be loaded. Reload the page.' : result.message;
			phase = 'error';
			if (!result.ok) onFailure(result);
			return;
		}
		if (result.data === 'too_large') {
			phase = 'too_large';
			return;
		}
		file = decodeText(result.data.bytes);
		if (!file) {
			phase = 'binary';
			return;
		}
		etag = result.data.etag;
		gone = false;
		phase = 'ready';
		await tick();
		if (own.signal.aborted || !host) return;
		editor = module.createEditor({
			parent: host,
			name,
			file,
			readOnly: !canWrite,
			label: label(name),
			onChange: () => {
				edits += 1;
				dirty = true;
			},
			onCursor: (atLine, atColumn) => {
				line = atLine;
				column = atColumn;
			},
			onSave: () => void save()
		});
	}

	const label = (of: string) => `Contents of ${visibleName(of)}`;

	$effect(() => {
		void api;
		untrack(() => void load());
	});

	// A rename or move keeps the text on screen, and saves go to the new path from then on.
	let shownPath = untrack(() => path);
	$effect(() => {
		const current = path;
		untrack(() => {
			if (current === shownPath) return;
			shownPath = current;
			if (editor) editor.rename(nameOf(current), label(nameOf(current)));
			else void load();
		});
	});

	$effect(() => {
		const readOnly = !canWrite;
		editor?.setReadOnly(readOnly);
	});

	/** `force` replaces whatever is there now. Returns whether the file was written. */
	export async function save(force = false): Promise<boolean> {
		if (!editor || !file || saving || !canWrite || (!dirty && !force)) return false;
		// Writing would bring back a file that was deleted, so that is asked about.
		if (gone && !force) {
			conflict = true;
			return false;
		}
		saving = true;
		const saved = edits;
		const target = path;
		const result = await api.write(
			target,
			encodeText(editor.text(), file.bom),
			force || !etag ? {} : { ifMatch: etag }
		);
		saving = false;
		// Renamed meanwhile: the text stays marked as unsaved.
		if (target !== path) return result.ok;
		// The button that saved is disabled now.
		void keepFocus(() => pane);
		if (result.ok) {
			etag = result.data.etag;
			conflict = false;
			gone = false;
			dirty = edits !== saved;
			toast(`${visibleName(name)} saved`);
			onSaved?.();
			return true;
		}
		if (result.code === 'file_changed') conflict = true;
		else {
			toast.error(`Could not save ${visibleName(name)}. ${result.message}`);
			onFailure(result);
		}
		return false;
	}

	function onkeydown(event: KeyboardEvent) {
		if (!active || event.defaultPrevented || !(event.ctrlKey || event.metaKey)) return;
		if (event.key.toLowerCase() !== 's') return;
		event.preventDefault();
		void save();
	}
</script>

<svelte:window {onkeydown} />

<section
	bind:this={pane}
	tabindex="-1"
	aria-label="Editor"
	class="-outline-offset-2 flex min-h-0 flex-1 flex-col overflow-hidden bg-well md:rounded-lg md:border md:border-border"
>
	<div
		class={[
			'flex min-h-13 flex-wrap items-center justify-between gap-2 border-b border-border py-2 pr-2',
			onBack ? 'pl-1' : 'pl-4'
		]}
	>
		<span class="flex min-w-0 flex-1 items-center gap-2.5">
			{#if onBack}
				<Button
					variant="ghost"
					size="icon"
					class="text-text-secondary"
					aria-label="Back to the list"
					onclick={onBack}
				>
					<ChevronLeftIcon aria-hidden="true" />
				</Button>
			{/if}
			<span class="flex min-w-0 flex-col md:flex-row md:items-center md:gap-2.5">
				<svelte:element this={`h${level}`} class="truncate font-mono text-[13px] font-normal">
					<FileName {name} />
				</svelte:element>
				<span class="shrink-0 text-xs text-warning" role="status">
					{dirty ? 'Unsaved changes' : ''}
				</span>
				{#if gone}
					<span class="shrink-0 text-xs text-danger">Deleted on the server</span>
				{/if}
				{#if phase === 'ready' && !canWrite}
					<span class="shrink-0 text-xs text-text-tertiary">Read only</span>
				{/if}
			</span>
		</span>
		<span class="flex gap-2">
			{#if phase === 'ready'}
				<Button
					variant="ghost"
					size="icon"
					class="text-text-secondary"
					aria-label="Find in file"
					title="Find in file (Ctrl+F)"
					onclick={() => editor?.find()}
				>
					<SearchIcon aria-hidden="true" />
				</Button>
			{/if}
			{#if phase === 'ready' && canWrite}
				<Button
					variant="ghost"
					class="text-text-secondary"
					disabled={!dirty || saving}
					onclick={() => {
						void load();
						void keepFocus(() => pane);
					}}
				>
					Discard
				</Button>
				<Button loading={saving} disabled={!dirty} onclick={() => void save()}>Save file</Button>
			{:else if phase === 'ready'}
				<Button variant="ghost" href={api.downloadUrl(path)} download data-sveltekit-reload>
					<DownloadIcon aria-hidden="true" />Download
				</Button>
			{/if}
		</span>
	</div>

	{#if phase === 'ready'}
		<div class="relative min-h-80 flex-1">
			<div bind:this={host} class="absolute inset-0"></div>
		</div>
		<div
			class="flex flex-wrap justify-between gap-x-4 border-t border-border px-4 py-2 text-xs leading-5 text-text-secondary"
		>
			<span>{running ? 'Restart the server to apply changes' : ''}</span>
			<span class="font-mono">Ln {line}, Col {column}</span>
		</div>
	{:else if phase === 'loading'}
		<div class="flex min-h-80 flex-1 flex-col gap-3 p-4" aria-busy="true">
			<span class="sr-only">Loading the file</span>
			{#each ['w-60', 'w-40', 'w-48', 'w-32', 'w-56', 'w-44'] as width (width)}
				<Skeleton class={['h-3 max-w-full', width]} />
			{/each}
		</div>
	{:else}
		<div class="flex min-h-80 flex-1 items-center justify-center p-4">
			<Empty.Root>
				<Empty.Header>
					<Empty.Media variant="icon"><FileWarningIcon aria-hidden="true" /></Empty.Media>
					<Empty.Title>
						<svelte:element this={`h${level + 1}`}>
							{phase === 'too_large'
								? 'Too large to edit here'
								: phase === 'binary'
									? 'Not a text file'
									: 'Could not open the file'}
						</svelte:element>
					</Empty.Title>
					<Empty.Description>
						{phase === 'too_large'
							? 'Files over 2 MB are not opened in the browser. Download it, or edit it over SFTP.'
							: phase === 'binary'
								? 'It is not UTF-8 text, so saving it here would damage it.'
								: message}
					</Empty.Description>
				</Empty.Header>
				<Empty.Content>
					{#if phase === 'error'}
						<Button variant="secondary" onclick={() => void load()}>Retry</Button>
					{:else}
						<Button variant="secondary" href={api.downloadUrl(path)} download data-sveltekit-reload>
							<DownloadIcon aria-hidden="true" />Download
						</Button>
					{/if}
				</Empty.Content>
			</Empty.Root>
		</div>
	{/if}
</section>

<AlertDialog.Root bind:open={conflict}>
	<!-- What had focus before may be gone, as after Reload. -->
	<AlertDialog.Content
		onCloseAutoFocus={(event) => {
			event.preventDefault();
			pane?.focus({ preventScroll: true });
		}}
	>
		<AlertDialog.Header>
			<AlertDialog.Title>The file changed on disk</AlertDialog.Title>
			<AlertDialog.Description>
				<span class="font-mono wrap-anywhere">{visibleName(name)}</span> was changed or removed after
				you opened it. Reloading drops your changes. Saving anyway replaces what is there now.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="secondary" onclick={() => void load()}>Reload</Button>
			<Button variant="destructive" loading={saving} onclick={() => void save(true)}>
				Save anyway
			</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
