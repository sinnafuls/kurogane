<!--
	A slider for one value: the browser's own range input in the panel's style. It never changes
	its value by itself, so a value between two steps, typed elsewhere, stays as it was typed.
-->
<script lang="ts">
	import { cn, type WithElementRef } from '#lib/utils.js';
	import type { HTMLInputAttributes } from 'svelte/elements';

	type Props = WithElementRef<
		Omit<HTMLInputAttributes, 'type' | 'value' | 'min' | 'max' | 'step'>
	> & {
		value: number;
		min: number;
		max: number;
		step?: number;
		/** Called with the new value when the user moves the slider. */
		onValueChange?: (value: number) => void;
	};

	let {
		ref = $bindable(null),
		value,
		min,
		max,
		step = 1,
		onValueChange,
		class: className,
		...restProps
	}: Props = $props();

	const share = $derived(max > min ? Math.min(1, Math.max(0, (value - min) / (max - min))) : 0);

	// The browser moves its own value into the range. When the range changes and the value does
	// not, it has to be given again, or the thumb stays where the old range put it.
	$effect(() => {
		void [min, max, step];
		if (ref) (ref as HTMLInputElement).value = String(value);
	});
</script>

<input
	bind:this={ref}
	data-slot="slider"
	type="range"
	{min}
	{max}
	{step}
	{value}
	oninput={(event) => onValueChange?.(event.currentTarget.valueAsNumber)}
	style:--share={share}
	class={cn('slider h-4 w-full min-w-0 cursor-pointer pointer-coarse:h-11', className)}
	{...restProps}
/>

<style>
	.slider {
		appearance: none;
		background: transparent;
		border-radius: 4px;
		/* The middle of the thumb, which stays inside the track at both ends. */
		--fill: calc(8px + (100% - 16px) * var(--share));
		--track: linear-gradient(to right, var(--text) var(--fill), var(--control) var(--fill));
	}
	.slider:disabled {
		cursor: not-allowed;
		opacity: 0.5;
	}
	.slider::-webkit-slider-runnable-track {
		height: 4px;
		border-radius: 2px;
		background: var(--track);
	}
	.slider::-moz-range-track {
		height: 4px;
		border-radius: 2px;
		background: var(--track);
	}
	.slider::-webkit-slider-thumb {
		appearance: none;
		width: 16px;
		height: 16px;
		margin-top: -6px;
		border-radius: 50%;
		background: var(--text);
	}
	.slider::-moz-range-thumb {
		width: 16px;
		height: 16px;
		border: 0;
		border-radius: 50%;
		background: var(--text);
	}
</style>
