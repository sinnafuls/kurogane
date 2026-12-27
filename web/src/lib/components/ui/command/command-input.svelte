<script lang="ts">
	import { Command as CommandPrimitive } from 'bits-ui';
	import SearchIcon from '@lucide/svelte/icons/search';
	import { cn } from '#lib/utils.js';

	let {
		ref = $bindable(null),
		class: className,
		value = $bindable(''),
		...restProps
	}: CommandPrimitive.InputProps = $props();
</script>

<!-- The field always has focus while the palette is open, so the caret marks it, not a ring. -->
<div
	data-slot="command-input-wrapper"
	class="flex h-13 shrink-0 items-center gap-3 border-b border-border-strong px-4 text-text-secondary"
>
	<SearchIcon class="size-4 shrink-0" aria-hidden="true" />
	<CommandPrimitive.Input
		bind:value
		bind:ref
		data-slot="command-input"
		class={cn(
			'h-full min-w-0 flex-1 bg-transparent text-base text-text caret-copper outline-none placeholder:text-text-tertiary disabled:cursor-not-allowed disabled:opacity-50',
			className
		)}
		{...restProps}
	/>
</div>
