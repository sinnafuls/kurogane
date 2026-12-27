<script lang="ts">
	import { Label } from '#lib/components/ui/label/index.js';
	import { cn } from '#lib/utils.js';
	import type { ComponentProps } from 'svelte';

	let {
		ref = $bindable(null),
		class: className,
		children,
		...restProps
	}: ComponentProps<typeof Label> = $props();
</script>

<Label
	bind:ref
	data-slot="field-label"
	class={cn(
		'group/field-label peer/field-label flex w-fit gap-2 group-data-[disabled=true]/field:opacity-50 group-data-[orientation=horizontal]/field:text-sm group-data-[orientation=horizontal]/field:leading-5 group-data-[orientation=horizontal]/field:font-normal group-data-[orientation=horizontal]/field:text-text has-[>[data-slot=field]]:rounded-md has-[>[data-slot=field]]:border has-[>[data-slot=field]]:border-border has-[>[data-slot=field]]:not-has-[:disabled,[data-disabled]]:hover:border-border-strong has-data-checked:border-border-strong has-data-checked:bg-selected *:data-[slot=field]:p-3',
		'has-[>[data-slot=field]]:w-full has-[>[data-slot=field]]:flex-col',
		className
	)}
	{...restProps}
>
	{@render children?.()}
</Label>
