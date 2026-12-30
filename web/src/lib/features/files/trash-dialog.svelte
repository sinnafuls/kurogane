<!-- What was deleted in the last days: put it back, or delete it for good. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import FolderIcon from '@lucide/svelte/icons/folder';
	import FileIcon from '@lucide/svelte/icons/file';
	import type { TrashApi, TrashItem } from '#lib/api/files.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { stamp } from '#lib/features/audit/describe.js';
	import { bytesUsed } from '#lib/features/console/units.js';
	import { visibleName } from './file-name.svelte';

	interface Props {
		open: boolean;
		api: TrashApi;
		canWrite: boolean;
		onRestored: () => void;
		onFailure: (failure: Failure) => void;
	}

	let { open = $bindable(false), api, canWrite, onRestored, onFailure }: Props = $props();

	let items = $state.raw<TrashItem[]>();
	let days = $state(7);
	let failed = $state.raw<Failure>();
	let message = $state('');
	let done = $state('');
	let restoring = $state(false);
	let selected = $state.raw(new Set<string>());
	/** What is about to be deleted for good: these, or with null everything. */
	let doomed = $state.raw<string[] | null>(null);
	let confirming = $state(false);

	const chosen = $derived(items?.filter((item) => selected.has(item.id)) ?? []);

	async function load() {
		failed = undefined;
		const result = await api.list();
		if (result.ok) {
			items = result.data.items;
			days = result.data.keep_days;
		} else {
			failed = result;
			onFailure(result);
		}
	}

	$effect(() => {
		if (!open) return;
		untrack(() => {
			items = undefined;
			selected = new Set();
			message = done = '';
			void load();
		});
	});

	function pick(id: string, on: boolean) {
		const next = new Set(selected);
		if (on) next.add(id);
		else next.delete(id);
		selected = next;
	}

	/** At most 1000 at a time, which is also all that is listed. */
	async function restore() {
		if (restoring) return;
		restoring = true;
		message = done = '';
		const count = chosen.length;
		const result = await api.restore(chosen.map((item) => item.id));
		restoring = false;
		if (result.ok) done = count === 1 ? 'Restored 1 item.' : `Restored ${count} items.`;
		else {
			message =
				result.code === 'file_exists'
					? 'Something is already where one of these was, and nothing is replaced. Move or rename what is there, then restore again. Items restored before it stay restored.'
					: result.message;
			onFailure(result);
		}
		// Some may be back even when others were refused.
		onRestored();
		selected = new Set();
		await load();
	}

	function ask(ids: string[] | null) {
		message = done = '';
		doomed = ids;
		confirming = true;
	}

	async function erase(): Promise<Result<void>> {
		const result = await api.empty(doomed);
		if (!result.ok) onFailure(result);
		selected = new Set();
		await load();
		return result;
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="flex max-h-[85svh] flex-col gap-3 sm:max-w-2xl">
		<Dialog.Header>
			<Dialog.Title>Trash</Dialog.Title>
			<Dialog.Description>
				Deleted files are kept here for {days} days. They count towards the disk limit until they are
				deleted for good.
			</Dialog.Description>
		</Dialog.Header>

		{#if message}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{message}</Alert.Description>
			</Alert.Root>
		{/if}
		<p class="text-[13px] text-success empty:hidden" role="status">{done}</p>

		<div class="min-h-0 overflow-y-auto">
			<LoadState what="deleted files" failure={failed} loading={!items} onRetry={() => void load()}>
				{#if !items?.length}
					<p class="py-4 text-[13px] text-text-secondary">The trash is empty.</p>
				{:else}
					<ul aria-label="Deleted files" class="divide-y divide-border-subtle">
						{#each items as item (item.id)}
							{const Icon = $derived(item.kind === 'directory' ? FolderIcon : FileIcon)}
							<li>
								<label class="flex cursor-pointer items-start gap-2.5 py-2 pointer-coarse:min-h-11">
									{#if canWrite}
										<Checkbox
											class="mt-0.5"
											bind:checked={() => selected.has(item.id), (on) => pick(item.id, on === true)}
										/>
									{/if}
									<Icon class="mt-0.5 size-4 shrink-0 text-text-tertiary" aria-hidden="true" />
									<span class="flex min-w-0 flex-col">
										<span class="font-mono text-[13px] wrap-anywhere">
											{visibleName(item.path)}
										</span>
										<span class="text-xs text-text-tertiary">
											{bytesUsed(item.size_bytes)} · deleted {stamp(
												Date.parse(item.deleted_at),
												Date.now()
											)} · gone {stamp(Date.parse(item.expires_at), Date.now())}
										</span>
									</span>
								</label>
							</li>
						{/each}
					</ul>
				{/if}
			</LoadState>
		</div>

		{#if canWrite && items?.length}
			<div class="flex flex-wrap justify-end gap-2">
				<Button variant="ghost" class="mr-auto text-danger" onclick={() => ask(null)}>
					Empty trash
				</Button>
				<Button
					variant="destructive"
					disabled={chosen.length === 0}
					onclick={() => ask(chosen.map((item) => item.id))}
				>
					Delete for good
				</Button>
				<Button disabled={chosen.length === 0} loading={restoring} onclick={restore}>
					Restore
				</Button>
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>

<ConfirmDialog
	bind:open={confirming}
	title={doomed === null
		? 'Empty the trash?'
		: `Delete ${doomed.length === 1 ? '1 item' : `${doomed.length} items`} for good?`}
	description="This cannot be undone."
	action={doomed === null ? 'Empty trash' : 'Delete for good'}
	run={erase}
/>
