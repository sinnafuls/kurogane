<!-- One card of the Settings page. -->
<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		description?: string;
		children: Snippet;
	}

	let { title, description, children }: Props = $props();

	const uid = $props.id();
</script>

<section
	aria-labelledby="{uid}-title"
	class="flex flex-col gap-4 rounded-lg border border-border bg-surface px-5 py-4"
>
	<div class="flex flex-col gap-0.5">
		<h3 id="{uid}-title" class="text-[15px] leading-[22px] font-semibold">{title}</h3>
		{#if description}
			<p class="text-[13px] text-text-secondary">{description}</p>
		{/if}
	</div>
	{@render children()}
</section>
