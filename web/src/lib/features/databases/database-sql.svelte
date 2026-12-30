<!-- Writing a database out as SQL, and running an SQL file in it. -->
<script lang="ts">
	import DownloadIcon from '@lucide/svelte/icons/download';
	import UploadIcon from '@lucide/svelte/icons/upload';
	import { onDestroy } from 'svelte';
	import type { Database, DatabasesApi } from '#lib/api/data.js';
	import type { Failure } from '#lib/api/panel.js';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { fileSize } from '#lib/features/files/format.js';

	interface Props {
		api: DatabasesApi;
		database: Database;
		onFailure: (failure: Failure) => void;
		/** Called after an import, which changes the size. */
		onImported: () => void;
	}

	let { api, database, onFailure, onImported }: Props = $props();

	const MAX_FILE = 256 * 1024 * 1024;

	let picker = $state<HTMLInputElement | null>(null);
	/** Bytes received while an export is under way. */
	let received = $state<number>();
	let file = $state.raw<File>();
	/** Bytes sent while an import is under way. */
	let sent = $state<number>();
	let done = $state('');
	let problem = $state('');

	const exporting = $derived(received !== undefined);
	const importing = $derived(sent !== undefined);
	const percent = $derived(
		file?.size ? Math.min(100, Math.round(((sent ?? 0) / file.size) * 100)) : 100
	);

	const download = new AbortController();
	let upload: { cancel: () => void } | undefined;
	onDestroy(() => {
		download.abort();
		upload?.cancel();
	});

	function refused(failure: Failure) {
		if (download.signal.aborted) return;
		problem = failure.fields.body ?? failure.message;
		onFailure(failure);
	}

	async function save() {
		if (exporting) return;
		problem = done = '';
		received = 0;
		const result = await api.exportSql(database.id, download.signal, (bytes) => (received = bytes));
		received = undefined;
		if (!result.ok) return refused(result);
		const url = URL.createObjectURL(result.data);
		const link = document.createElement('a');
		link.href = url;
		link.download = `${database.name.replace(/[^A-Za-z0-9_-]/g, '')}.sql`;
		link.click();
		setTimeout(() => URL.revokeObjectURL(url), 60_000);
		done = `Exported ${fileSize(result.data.size)}.`;
	}

	function chosen(picked: File | undefined) {
		problem = done = '';
		file = undefined;
		if (!picked) return;
		if (picked.size > MAX_FILE) problem = 'The file is over 256 MiB.';
		else file = picked;
	}

	async function run() {
		if (!file || importing) return;
		problem = done = '';
		sent = 0;
		const sending = api.importSql(database.id, file, (bytes) => (sent = bytes));
		upload = sending;
		const result = await sending.done;
		upload = undefined;
		sent = undefined;
		file = undefined;
		if (result.ok) {
			const count = result.data.statements;
			done = `Imported ${count.toLocaleString('en-GB')} ${count === 1 ? 'statement' : 'statements'}.`;
		} else refused(result);
		onImported();
	}
</script>

<div class="flex flex-col items-start gap-3 border-t border-border p-4 sm:px-5">
	<div class="flex flex-wrap gap-2">
		<Button variant="secondary" loading={exporting} disabled={importing} onclick={save}>
			<DownloadIcon aria-hidden="true" />Export SQL
		</Button>
		<Button variant="secondary" disabled={importing || exporting} onclick={() => picker?.click()}>
			<UploadIcon aria-hidden="true" />Import SQL
		</Button>
		<input
			bind:this={picker}
			type="file"
			accept=".sql,application/sql,text/plain"
			class="hidden"
			aria-label="SQL file to import"
			onchange={(event) => {
				chosen(event.currentTarget.files?.[0]);
				event.currentTarget.value = '';
			}}
		/>
	</div>

	{#if exporting}
		<p class="text-text-secondary" role="status">
			Exporting, {fileSize(received ?? 0)} so far. The file is saved once it is complete.
		</p>
	{/if}

	{#if file}
		<div class="flex w-full flex-col items-start gap-2">
			<p class="wrap-anywhere">
				<span class="font-mono"><UntrustedText text={file.name} /></span>
				({fileSize(file.size)}) into {visibleText(database.name)}
			</p>
			{#if importing}
				<p role="status">
					{percent < 100 ? `Uploading, ${percent}%` : 'Running the statements'}
				</p>
				<Progress value={percent} aria-label="Upload of the SQL file" />
				<Button variant="secondary" onclick={() => upload?.cancel()}>Stop the import</Button>
			{:else}
				<p class="text-warning">
					Statements run one after another and it stops at the first that fails. Those before it
					stay done.
				</p>
				<div class="flex gap-2">
					<Button onclick={run}>Run the file</Button>
					<Button variant="ghost" onclick={() => (file = undefined)}>Cancel</Button>
				</div>
			{/if}
		</div>
	{/if}

	<p class="text-success empty:hidden" role="status">{done}</p>
	{#if problem}
		<Alert.Root variant="destructive">
			<Alert.Description class="text-text wrap-anywhere">
				<UntrustedText text={problem} />
			</Alert.Description>
		</Alert.Root>
	{/if}
</div>
