<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		description: string;
		actions?: Snippet;
		/** 2 inside a server, where the server's name is the first heading. */
		level?: 1 | 2;
	}

	let { title, description, actions, level = 1 }: Props = $props();
</script>

<header
	class="flex flex-wrap items-center justify-between gap-4 border-b border-border pb-4 md:pb-5"
>
	<div class="flex min-w-0 flex-col gap-1">
		<svelte:element
			this={`h${level}`}
			class="text-2xl leading-[30px] font-semibold tracking-tight wrap-anywhere"
		>
			{title}
		</svelte:element>
		<p class="text-[13px] text-text-secondary">{description}</p>
	</div>
	{#if actions}
		<div class="flex flex-wrap gap-2">{@render actions()}</div>
	{/if}
</header>
