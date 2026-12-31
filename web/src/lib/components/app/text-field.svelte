<!-- A text input with its label, hint and error. -->
<script lang="ts">
	import type { HTMLInputAttributes } from 'svelte/elements';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props extends Omit<HTMLInputAttributes, 'value' | 'type' | 'files'> {
		label: string;
		value: string;
		error?: string;
		hint?: string;
		type?: 'text' | 'password' | 'number' | 'time' | 'url';
		mono?: boolean;
	}

	let {
		label,
		value = $bindable(''),
		error,
		hint,
		type = 'text',
		mono = false,
		...rest
	}: Props = $props();

	const uid = $props.id();
	const describedBy = $derived(
		[hint && `${uid}-hint`, error && `${uid}-error`].filter(Boolean).join(' ') || undefined
	);
</script>

<Field.Field>
	<Field.Label for={uid}>{label}</Field.Label>
	<!-- A number input would hand back a number; the form keeps what was typed. -->
	<Input
		id={uid}
		type={type === 'number' ? 'text' : type}
		inputmode={type === 'number' ? 'numeric' : undefined}
		bind:value
		autocomplete={type === 'password' ? 'new-password' : 'off'}
		autocapitalize="none"
		autocorrect="off"
		spellcheck={false}
		class={mono ? 'font-mono' : undefined}
		aria-invalid={error ? 'true' : undefined}
		aria-describedby={describedBy}
		{...rest}
	/>
	{#if hint}
		<Field.Description id="{uid}-hint">{hint}</Field.Description>
	{/if}
	{#if error}
		<Field.Error id="{uid}-error">{error}</Field.Error>
	{/if}
</Field.Field>
