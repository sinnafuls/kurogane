<!-- What is in the server's files, and what can be done with each. -->
<script lang="ts">
	import { patchContent, removeContent, type InstalledItem } from '#lib/api/content.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { fileSize } from '#lib/features/files/format.js';
	import { toast } from 'svelte-sonner';
	import { sourceNames } from './words.js';

	interface Props {
		serverId: string;
		items: InstalledItem[];
		label: string;
		/** False for someone who may only look. */
		manage: boolean;
		/** Why nothing can be changed now. */
		why: string;
		/** Whether the server loads and unloads files as they change. */
		reloads: boolean;
		/** Whether a source could not be asked about some of these. */
		unasked: boolean;
		onUpdate: (id: string) => void;
		onChanged: () => void;
		onFailure: (failure: Failure) => void;
	}

	let {
		serverId,
		items,
		label,
		manage,
		why,
		reloads,
		unasked,
		onUpdate,
		onChanged,
		onFailure
	}: Props = $props();

	let pending = $state('');
	let removing = $state.raw<InstalledItem>();
	let removeOpen = $state(false);
	let overwriting = $state.raw<InstalledItem>();
	let overwriteOpen = $state(false);

	const sides = { both: 'Server and players', client: 'Players only', server: 'Server only' };

	async function patch(item: InstalledItem, body: Parameters<typeof patchContent>[2]) {
		pending = item.id;
		const result = await patchContent(serverId, item.id, body);
		pending = '';
		if (!result.ok) {
			onFailure(result);
			toast.error(result.message);
		}
		onChanged();
	}

	async function remove(): Promise<Result<unknown>> {
		const result = await removeContent(serverId, removing?.id ?? '');
		if (result.ok) onChanged();
		else onFailure(result);
		return result;
	}

	const marks = (item: (typeof items)[number]) =>
		[!item.enabled && 'Off', item.pinned && 'Pinned', item.from_pack && 'From the pack']
			.filter(Boolean)
			.join(' · ');
</script>

<ul aria-label={label} class="rounded-lg border border-border bg-surface">
	{#each items as item (item.id)}
		{const name = $derived(visibleText(item.title))}
		<li
			class="flex flex-wrap items-center gap-3 border-t border-border p-3 first:border-t-0 sm:px-4"
		>
			<div class="flex min-w-0 flex-1 basis-56 flex-col gap-1 text-[13px]">
				<p class="flex flex-wrap items-center gap-2">
					<span class="text-sm font-medium wrap-anywhere"><UntrustedText text={item.title} /></span>
					{#if marks(item)}<Pill tone="neutral" label={marks(item)} />{/if}
					{#if item.edited}<Pill tone="warning" label="Changed by hand" />{/if}
				</p>
				<p class="wrap-anywhere text-text-secondary">
					{item.source
						? sourceNames[item.source]
						: unasked
							? 'Source not known yet'
							: 'No source knows this file'}
					{#if item.version}
						· <span class="font-mono"><UntrustedText text={item.version} /></span>
					{/if}
					{#if item.side !== 'unknown'}· {sides[item.side]}{/if}
					· {fileSize(item.size_bytes)}
				</p>
				<p class="font-mono wrap-anywhere text-text-tertiary">
					<UntrustedText text={item.path} />
				</p>
				{#if item.update}
					<p class="wrap-anywhere">
						Update:
						<span class="font-mono"><UntrustedText text={item.update.name} /></span>
						{#if item.pinned}
							<span class="text-text-secondary">(pinned, so it is left out)</span>
						{/if}
					</p>
				{/if}
				{#if item.conflicts.length > 0}
					<p class="wrap-anywhere text-warning">
						Cannot run beside <UntrustedText text={item.conflicts.join(', ')} />
					</p>
				{/if}
			</div>
			{#if manage}
				<div class="ml-auto flex flex-wrap items-center gap-2">
					<Switch
						aria-label="Turn on {name}"
						bind:checked={() => item.enabled, (enabled) => void patch(item, { enabled })}
						disabled={Boolean(why) || pending === item.id}
					/>
					{#if item.update && !item.pinned}
						<Button
							variant="secondary"
							disabled={Boolean(why)}
							onclick={() => {
								if (!item.edited) return onUpdate(item.id);
								overwriting = item;
								overwriteOpen = true;
							}}
						>
							Update<span class="sr-only"> {name}</span>
						</Button>
					{/if}
					<Button
						variant="secondary"
						aria-pressed={item.pinned}
						disabled={pending === item.id}
						onclick={() => void patch(item, { pinned: !item.pinned })}
					>
						Pin<span class="sr-only"> {name}</span>
					</Button>
					<Button
						variant="secondary"
						disabled={Boolean(why)}
						onclick={() => {
							removing = item;
							removeOpen = true;
						}}
					>
						Remove<span class="sr-only"> {name}</span>
					</Button>
				</div>
			{/if}
		</li>
	{/each}
</ul>

<ConfirmDialog
	bind:open={removeOpen}
	title="Remove {visibleText(removing?.title ?? '')}?"
	description={reloads
		? 'Its file is removed from the server, and Oxide or Carbon unloads it.'
		: 'Its file is removed from the server. A running server keeps what it has loaded until it restarts.'}
	action="Remove"
	run={remove}
/>

<ConfirmDialog
	bind:open={overwriteOpen}
	title="Update {visibleText(overwriting?.title ?? '')}?"
	description="Its file is not as it was published, so it may have been changed by hand. Those changes are lost. A backup keeps the old file, unless an admin turned backups off."
	action="Update"
	run={async () => {
		onUpdate(overwriting?.id ?? '');
		return { ok: true, data: undefined };
	}}
/>
