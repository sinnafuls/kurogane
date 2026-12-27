<script lang="ts">
	import { RadioGroup as RadioGroupPrimitive } from 'bits-ui';
	import CircleIcon from '@lucide/svelte/icons/circle';
	import { cn, type WithoutChildrenOrChild } from '#lib/utils.js';

	let {
		ref = $bindable(null),
		class: className,
		...restProps
	}: WithoutChildrenOrChild<RadioGroupPrimitive.ItemProps> = $props();
</script>

<RadioGroupPrimitive.Item
	bind:ref
	data-slot="radio-group-item"
	class={cn(
		'group/radio-group-item peer relative flex aspect-square size-4 shrink-0 rounded-full border border-text-tertiary bg-well after:absolute after:top-1/2 after:left-1/2 after:size-8 after:-translate-1/2 pointer-coarse:after:size-11 hover:border-text-secondary disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger data-checked:border-text data-checked:bg-text',
		className
	)}
	{...restProps}
>
	{#snippet children({ checked })}
		<div data-slot="radio-group-indicator" class="flex size-4 items-center justify-center">
			{#if checked}
				<CircleIcon
					class="absolute top-1/2 left-1/2 size-1.5 -translate-x-1/2 -translate-y-1/2 rounded-full bg-background text-background"
				/>
			{/if}
		</div>
	{/snippet}
</RadioGroupPrimitive.Item>
