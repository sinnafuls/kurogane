<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		title: string;
		note?: string;
		class?: string;
		children: Snippet;
	}

	let { title, note, class: className, children }: Props = $props();
</script>

<div class="flex min-w-0 flex-col gap-3">
	<div class="flex flex-col gap-0.5">
		<h3 class="text-[13px] font-medium">{title}</h3>
		{#if note}
			<p class="max-w-[70ch] text-xs text-text-tertiary">{note}</p>
		{/if}
	</div>
	<div class={['flex min-w-0 flex-wrap items-end gap-x-5 gap-y-4', className]}>
		{@render children()}
	</div>
</div>
