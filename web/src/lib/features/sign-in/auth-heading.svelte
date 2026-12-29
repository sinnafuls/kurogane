<!-- The heading of a column in the auth layout. Narrow screens get the small tile above it. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import ElementTile from '#lib/components/app/element-tile.svelte';

	interface Props {
		title: string;
		/** A line under the title. `children` replaces it where it needs more than text. */
		description?: string;
		children?: Snippet;
		/** The heading, for moving focus to it when the step changes. */
		ref?: HTMLElement | null;
	}

	let { title, description, children, ref = $bindable(null) }: Props = $props();
</script>

<div class="flex flex-col gap-1.5">
	<div class="mb-4 lg:hidden">
		<ElementTile symbol="Fe" number={26} size={44} accent />
	</div>
	<h1
		bind:this={ref}
		tabindex="-1"
		class="text-2xl leading-8 font-semibold tracking-[-0.02em] outline-none"
	>
		{title}
	</h1>
	{#if children}
		<p class="text-text-secondary">{@render children()}</p>
	{:else if description}
		<p class="text-text-secondary">{description}</p>
	{/if}
</div>
