<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		id: string;
		title: string;
		description: string;
		children: Snippet;
	}

	let { id, title, description, children }: Props = $props();
</script>

<section
	{id}
	aria-labelledby="{id}-title"
	class="flex scroll-mt-6 flex-col gap-6 border-t border-border pt-8 first:border-t-0 first:pt-0"
>
	<div class="flex flex-col gap-1">
		<h2 id="{id}-title" class="text-base leading-6 font-semibold">{title}</h2>
		<p class="max-w-[70ch] text-[13px] text-text-secondary">{description}</p>
	</div>
	{@render children()}
</section>
