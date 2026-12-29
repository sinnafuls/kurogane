<script lang="ts">
	import LayoutGridIcon from '@lucide/svelte/icons/layout-grid';
	import RowsIcon from '@lucide/svelte/icons/rows-3';
	import SearchIcon from '@lucide/svelte/icons/search';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import type { ListView, StateFilter } from './types.js';

	interface Props {
		query: string;
		filter: StateFilter;
		view: ListView;
		/** The tag the list is narrowed to, or nothing. */
		tag: string;
		/** The tags to choose from. Without any there is no choice. */
		tags: string[];
		onTag?: (tag: string) => void;
		/** The rows and cards switch is offered only where both layouts exist. */
		showView: boolean;
		input?: HTMLInputElement | null;
	}

	let {
		query = $bindable(),
		filter = $bindable(),
		view = $bindable(),
		tag,
		tags,
		onTag,
		showView,
		input = $bindable(null)
	}: Props = $props();

	const filters: { value: StateFilter; label: string }[] = [
		{ value: 'all', label: 'All' },
		{ value: 'running', label: 'Running' },
		{ value: 'offline', label: 'Offline' },
		{ value: 'attention', label: 'Attention' }
	];

	const views = [
		{ value: 'rows', label: 'Show as rows', icon: RowsIcon },
		{ value: 'cards', label: 'Show as cards', icon: LayoutGridIcon }
	] as const;

	const segment =
		'flex h-7 items-center justify-center rounded-md text-[13px] whitespace-nowrap text-text-secondary hover:text-text aria-pressed:bg-border aria-pressed:text-text pointer-coarse:h-11';
</script>

<div class="flex flex-wrap justify-between gap-3">
	<InputGroup.Root class="max-w-[360px] flex-[1_1_240px]">
		<InputGroup.Addon class="pl-2.5 text-text-tertiary">
			<SearchIcon class="size-4" aria-hidden="true" />
		</InputGroup.Addon>
		<InputGroup.Input
			bind:ref={input}
			bind:value={query}
			type="search"
			aria-label="Filter by name or address"
			placeholder="Filter by name or address"
			autocomplete="off"
			spellcheck={false}
			class="px-2 text-[13px] [&::-webkit-search-cancel-button]:hidden"
		/>
	</InputGroup.Root>

	<div class="flex flex-wrap gap-2">
		{#if tags.length > 0}
			<select
				aria-label="Filter by tag"
				value={tag}
				onchange={(event) => onTag?.(event.currentTarget.value)}
				class="h-(--control-height) max-w-48 rounded-lg border border-border bg-well px-2 text-[13px] text-text hover:border-border-strong pointer-coarse:text-base"
			>
				<option value="">All tags</option>
				{#each tags as option (option)}
					<option value={option}>{visibleText(option)}</option>
				{/each}
			</select>
		{/if}

		<div
			role="group"
			aria-label="Filter by state"
			class="flex gap-0.5 rounded-lg border border-border bg-well p-0.5"
		>
			{#each filters as option (option.value)}
				<button
					type="button"
					aria-pressed={filter === option.value}
					class={[segment, 'px-[11px] pointer-coarse:min-w-11']}
					onclick={() => (filter = option.value)}
				>
					{option.label}
				</button>
			{/each}
		</div>

		{#if showView}
			<div
				role="group"
				aria-label="Layout"
				class="flex gap-0.5 rounded-lg border border-border bg-well p-0.5"
			>
				{#each views as option (option.value)}
					<button
						type="button"
						aria-label={option.label}
						title={option.label}
						aria-pressed={view === option.value}
						class={[segment, 'w-7 pointer-coarse:w-11']}
						onclick={() => (view = option.value)}
					>
						<option.icon class="size-4" aria-hidden="true" />
					</button>
				{/each}
			</div>
		{/if}
	</div>
</div>
