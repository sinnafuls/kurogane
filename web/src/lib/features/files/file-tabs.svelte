<!--
	The open files. Plain buttons rather than ARIA tabs, which have no room for a second button
	to close each one.
-->
<script lang="ts" module>
	export interface Tab {
		id: number;
		path: string;
		dirty: boolean;
		/** Deleted on the server while it had unsaved changes. */
		gone: boolean;
	}
</script>

<script lang="ts">
	import XIcon from '@lucide/svelte/icons/x';
	import { tick } from 'svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import FileName, { visibleName } from './file-name.svelte';
	import { nameOf, parentOf } from './paths.js';

	interface Props {
		tabs: Tab[];
		/** The tab on screen, when one is. */
		activeId: number | undefined;
		onShow: (tab: Tab) => void;
		onClose: (tab: Tab) => void;
	}

	let { tabs, activeId, onShow, onClose }: Props = $props();

	// Files of one name are told apart by their folder.
	const repeated = $derived.by(() => {
		const names = tabs.map((tab) => nameOf(tab.path));
		return new Set(names.filter((name, at) => names.indexOf(name) !== at));
	});

	let list = $state<HTMLElement | null>(null);
	$effect(() => {
		if (activeId === undefined) return;
		void tick().then(() =>
			list
				?.querySelector('[aria-current]')
				?.closest('li')
				?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
		);
	});
</script>

<ul
	bind:this={list}
	data-file-tabs
	aria-label="Open files"
	class="flex shrink-0 gap-1 overflow-x-auto border-border bg-surface p-1 max-md:border-b md:rounded-lg md:border"
>
	{#each tabs as tab (tab.id)}
		{const name = $derived(nameOf(tab.path))}
		{const twice = $derived(repeated.has(name))}
		{const spoken = $derived(visibleName(twice ? tab.path : name))}
		<li
			class={[
				'flex shrink-0 items-center rounded-md border',
				tab.id === activeId ? 'border-border-strong bg-raised' : 'border-transparent'
			]}
		>
			<button
				type="button"
				aria-current={tab.id === activeId ? 'true' : undefined}
				aria-label="Tab {spoken}{tab.dirty ? ', unsaved changes' : ''}"
				title={visibleName(tab.path)}
				class="flex h-7 max-w-64 items-center gap-1.5 rounded-sm pr-1 pl-2.5 font-mono text-[13px] -outline-offset-2 pointer-coarse:h-11 pointer-coarse:min-w-11"
				onclick={() => onShow(tab)}
			>
				<span class={['truncate', tab.id !== activeId && 'text-text-secondary']}>
					<FileName {name} />
				</span>
				{#if twice}
					<span class="truncate text-xs text-text-tertiary">
						<FileName name={parentOf(tab.path)} />
					</span>
				{/if}
				{#if tab.dirty}
					<span data-unsaved class="size-2 shrink-0 rounded-full bg-warning" aria-hidden="true"
					></span>
				{/if}
			</button>
			<Button
				variant="ghost"
				size="icon-sm"
				class="text-text-tertiary"
				aria-label="Close {spoken}"
				onclick={() => onClose(tab)}
			>
				<XIcon aria-hidden="true" />
			</Button>
		</li>
	{/each}
</ul>
