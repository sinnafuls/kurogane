<!-- The browser's own select, with its label, hint and error. It suits long lists and phones. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { HTMLSelectAttributes } from 'svelte/elements';
	import * as Field from '#lib/components/ui/field/index.js';

	interface Props extends Omit<HTMLSelectAttributes, 'value'> {
		label: string;
		value: string;
		error?: string;
		hint?: string;
		children: Snippet;
	}

	let { label, value = $bindable(''), error, hint, children, ...rest }: Props = $props();

	const uid = $props.id();
	const describedBy = $derived(
		[hint && `${uid}-hint`, error && `${uid}-error`].filter(Boolean).join(' ') || undefined
	);
</script>

<Field.Field>
	<Field.Label for={uid}>{label}</Field.Label>
	<select
		id={uid}
		bind:value
		class="h-(--control-height) w-full min-w-0 rounded-md border border-border bg-well px-2 text-sm text-text hover:border-border-strong disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-danger pointer-coarse:text-base"
		aria-invalid={error ? 'true' : undefined}
		aria-describedby={describedBy}
		{...rest}
	>
		{@render children()}
	</select>
	{#if hint}
		<Field.Description id="{uid}-hint">{hint}</Field.Description>
	{/if}
	{#if error}
		<Field.Error id="{uid}-error">{error}</Field.Error>
	{/if}
</Field.Field>
