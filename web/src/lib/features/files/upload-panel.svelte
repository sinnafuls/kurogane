<!-- The uploads of this visit, each with its progress and a way to stop it. -->
<script lang="ts">
	import XIcon from '@lucide/svelte/icons/x';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import FileName, { visibleName } from './file-name.svelte';
	import { fileList, keepFocus } from './focus.js';
	import { fileSize } from './format.js';
	import type { Uploads } from './uploads.svelte.js';

	let { uploads }: { uploads: Uploads } = $props();

	let panel = $state<HTMLElement | null>(null);

	/** Takes one item off the list, or all, and keeps focus near where it was. */
	function remove(index?: number) {
		if (index !== undefined) uploads.remove(uploads.items[index].id);
		else if (uploads.busy) uploads.stop();
		else uploads.items = [];
		void keepFocus(() => {
			const buttons = panel?.querySelectorAll<HTMLElement>('li button');
			return buttons?.[Math.min(index ?? 0, buttons.length - 1)] ?? fileList();
		});
	}

	const done = $derived(uploads.items.filter((item) => item.status === 'done').length);
</script>

{#if uploads.items.length}
	<section
		bind:this={panel}
		aria-label="Uploads"
		class="border-border bg-surface max-md:border-b md:rounded-lg md:border"
	>
		<div class="flex items-center justify-between gap-3 border-b border-border py-1 pr-2 pl-4">
			<h2 class="text-[13px] font-normal text-text-secondary" aria-live="polite">
				Uploads: {done} of {uploads.items.length} finished
			</h2>
			<Button
				variant="ghost"
				size="sm"
				onclick={() => remove()}
			>
				{uploads.busy ? 'Cancel all' : 'Clear'}
			</Button>
		</div>
		<ul class="max-h-52 overflow-auto">
			{#each uploads.items as item, index (item.id)}
				{const percent = $derived(item.size ? Math.round((100 * item.sent) / item.size) : 0)}
				<li
					class="flex items-center gap-3 border-b border-border-subtle py-1.5 pr-2 pl-4 last:border-b-0"
				>
					<div class="flex min-w-0 flex-1 flex-col gap-1">
						<div class="flex justify-between gap-3">
							<span class="truncate font-mono text-xs"><FileName name={item.name} /></span>
							<span class="shrink-0 font-mono text-xs text-text-tertiary">
								{#if item.status === 'sending'}
									{fileSize(item.sent)} of {fileSize(item.size)}
								{:else}
									{fileSize(item.size)}
								{/if}
							</span>
						</div>
						{#if item.status === 'sending'}
							<Progress value={percent} aria-label="Uploading {visibleName(item.name)}" />
						{:else}
							<span
								class={['text-xs', item.status === 'failed' ? 'text-danger' : 'text-text-tertiary']}
							>
								{item.message ||
									{ queued: 'Waiting', exists: 'Already exists', done: 'Uploaded', failed: '' }[
										item.status
									]}
							</span>
						{/if}
					</div>
					<Button
						variant="ghost"
						size="icon-sm"
						class="text-text-secondary"
						aria-label="{item.status === 'done' || item.status === 'failed'
							? 'Dismiss'
							: 'Cancel'} {visibleName(item.name)}"
						onclick={() => remove(index)}
					>
						<XIcon aria-hidden="true" />
					</Button>
				</li>
			{/each}
		</ul>
	</section>
{/if}
