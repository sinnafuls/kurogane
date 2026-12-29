<!-- A few choices side by side, of which one is pressed. -->
<script lang="ts" generics="T extends string | number">
	interface Props {
		/** What is being chosen, for those who cannot see what the group stands beside. */
		label: string;
		options: readonly { value: T; label: string }[];
		value: T;
		disabled?: boolean;
		onChange?: (value: T) => void;
	}

	let { label, options, value = $bindable(), disabled = false, onChange }: Props = $props();

	function choose(next: T) {
		if (next === value) return;
		value = next;
		onChange?.(next);
	}
</script>

<div
	role="group"
	aria-label={label}
	class="flex max-w-full gap-0.5 overflow-x-auto rounded-lg border border-border bg-well p-0.5"
>
	{#each options as option (option.value)}
		<button
			type="button"
			aria-pressed={value === option.value}
			{disabled}
			class="flex h-7 items-center justify-center rounded-md px-[11px] text-[13px] whitespace-nowrap text-text-secondary hover:text-text disabled:cursor-not-allowed disabled:opacity-50 aria-pressed:bg-border aria-pressed:text-text pointer-coarse:h-11 pointer-coarse:min-w-11"
			onclick={() => choose(option.value)}
		>
			{option.label}
		</button>
	{/each}
</div>
