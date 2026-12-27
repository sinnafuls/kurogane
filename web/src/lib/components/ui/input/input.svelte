<script lang="ts">
	import { cn, type WithElementRef } from '#lib/utils.js';
	import type { HTMLInputAttributes, HTMLInputTypeAttribute } from 'svelte/elements';

	type InputType = Exclude<HTMLInputTypeAttribute, 'file'>;

	type Props = WithElementRef<
		Omit<HTMLInputAttributes, 'type'> &
			({ type: 'file'; files?: FileList | null } | { type?: InputType; files?: undefined })
	>;

	let {
		ref = $bindable(null),
		value = $bindable(),
		type,
		files = $bindable(),
		class: className,
		'data-slot': dataSlot = 'input',
		...restProps
	}: Props = $props();
</script>

{#if type === 'file'}
	<input
		bind:this={ref}
		data-slot={dataSlot}
		class={cn(
			'h-(--control-height) w-full min-w-0 px-3 py-1 file:inline-flex file:h-6 file:border-0 file:bg-transparent file:text-[13px] file:font-medium file:text-text disabled:pointer-events-none rounded-md border border-border bg-well text-sm text-text placeholder:text-text-tertiary hover:border-border-strong disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger pointer-coarse:text-base',
			className
		)}
		type="file"
		bind:files
		bind:value
		{...restProps}
	/>
{:else}
	<input
		bind:this={ref}
		data-slot={dataSlot}
		class={cn(
			'h-(--control-height) w-full min-w-0 px-3 py-1 file:inline-flex file:h-6 file:border-0 file:bg-transparent file:text-[13px] file:font-medium file:text-text disabled:pointer-events-none rounded-md border border-border bg-well text-sm text-text placeholder:text-text-tertiary hover:border-border-strong disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger pointer-coarse:text-base',
			className
		)}
		{type}
		bind:value
		{...restProps}
	/>
{/if}
