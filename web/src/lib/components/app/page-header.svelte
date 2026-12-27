<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		description: string;
		actions?: Snippet;
	}

	let { title, description, actions }: Props = $props();
</script>

<header
	class="flex flex-wrap items-center justify-between gap-4 border-b border-border pb-4 md:pb-5"
>
	<div class="flex flex-col gap-1">
		<h1 class="text-2xl leading-[30px] font-semibold tracking-tight">{title}</h1>
		<p class="text-[13px] text-text-secondary">{description}</p>
	</div>
	{#if actions}
		<div class="flex flex-wrap gap-2">{@render actions()}</div>
	{/if}
</header>
