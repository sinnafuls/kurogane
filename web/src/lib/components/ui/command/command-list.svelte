<script lang="ts">
	import { Command as CommandPrimitive, mergeProps } from 'bits-ui';
	import { cn, type WithoutChild } from '#lib/utils.js';

	let {
		ref = $bindable(null),
		class: className,
		children,
		...restProps
	}: WithoutChild<CommandPrimitive.ListProps> = $props();
</script>

<!--
	The input's aria-controls points at the viewport, so the listbox is rendered as the
	viewport too. Otherwise the combobox names an element that does not exist.
-->
<CommandPrimitive.List
	bind:ref
	data-slot="command-list"
	class={cn(
		'max-h-80 scroll-py-1.5 overflow-x-hidden overflow-y-auto p-1.5 outline-none',
		className
	)}
	{...restProps}
>
	{#snippet child({ props: listProps })}
		<CommandPrimitive.Viewport>
			{#snippet child({ props: viewportProps })}
				<div {...mergeProps(listProps, viewportProps)}>
					{@render children?.()}
				</div>
			{/snippet}
		</CommandPrimitive.Viewport>
	{/snippet}
</CommandPrimitive.List>
