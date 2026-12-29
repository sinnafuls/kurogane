<!-- A password input with its label, hint and error. -->
<script lang="ts">
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props {
		id: string;
		label: string;
		value: string;
		/** Emptied when the person types. */
		error?: string;
		description?: string;
		name?: string;
		autocomplete?: 'current-password' | 'new-password';
		ref?: HTMLInputElement | null;
	}

	let {
		id,
		label,
		value = $bindable(''),
		error = $bindable(''),
		description,
		name = 'password',
		autocomplete = 'current-password',
		ref = $bindable(null)
	}: Props = $props();

	const describedBy = $derived(
		[description && `${id}-hint`, error && `${id}-error`].filter(Boolean).join(' ') || undefined
	);
</script>

<Field.Field>
	<Field.Label for={id}>{label}</Field.Label>
	<Input
		bind:ref
		bind:value
		oninput={() => (error = '')}
		{id}
		{name}
		type="password"
		{autocomplete}
		aria-required="true"
		aria-invalid={error ? 'true' : undefined}
		aria-describedby={describedBy}
	/>
	{#if description}
		<Field.Description id="{id}-hint">{description}</Field.Description>
	{/if}
	{#if error}
		<Field.Error id="{id}-error">{error}</Field.Error>
	{/if}
</Field.Field>
