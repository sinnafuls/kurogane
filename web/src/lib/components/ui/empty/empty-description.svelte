<script lang="ts">
	import { cn, type WithElementRef } from '#lib/utils.js';
	import type { HTMLAttributes } from 'svelte/elements';

	let {
		ref = $bindable(null),
		class: className,
		children,
		...restProps
	}: WithElementRef<HTMLAttributes<HTMLDivElement>> = $props();
</script>

<div
	bind:this={ref}
	data-slot="empty-description"
	class={cn(
		'text-[13px] leading-5 text-text-secondary [&>a]:underline [&>a]:underline-offset-4 [&>a:hover]:text-text',
		className
	)}
	{...restProps}
>
	{@render children?.()}
</div>
