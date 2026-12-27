<script lang="ts">
	import { cn, type WithElementRef } from '#lib/utils.js';
	import type { HTMLTableAttributes } from 'svelte/elements';

	let {
		ref = $bindable(null),
		class: className,
		children,
		...restProps
	}: WithElementRef<HTMLTableAttributes> = $props();

	let container = $state<HTMLDivElement | null>(null);
	let scrolls = $state(false);

	// A table wider than its frame scrolls sideways. The frame then takes keyboard focus,
	// so the arrow keys can scroll it; a table that fits adds no tab stop.
	$effect(() => {
		const frame = container;
		const table = ref;
		if (!frame || !table) return;
		const observer = new ResizeObserver(() => {
			scrolls = frame.scrollWidth > frame.clientWidth;
		});
		observer.observe(frame);
		observer.observe(table);
		return () => observer.disconnect();
	});
</script>

<!-- The tab stop is deliberate: a region that scrolls must be reachable by keyboard (WCAG 2.1.1). -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
	bind:this={container}
	data-slot="table-container"
	role={scrolls ? 'group' : undefined}
	aria-label={scrolls ? 'Table, scrolls sideways' : undefined}
	tabindex={scrolls ? 0 : undefined}
	class="relative w-full overflow-x-auto rounded-lg border border-border bg-surface"
>
	<table
		bind:this={ref}
		data-slot="table"
		class={cn('w-full caption-bottom text-sm', className)}
		{...restProps}
	>
		{@render children?.()}
	</table>
</div>
