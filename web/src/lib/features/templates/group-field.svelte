<!-- The group of a template that is being added. Left alone, the panel chooses. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import type { TemplateGroup } from '#lib/api/panel.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Field from '#lib/components/ui/field/index.js';
	import * as Select from '#lib/components/ui/select/index.js';
	import type { TemplatesApi } from './api.js';

	interface Props {
		api: TemplatesApi;
		/** A group's ID, null for none, or undefined to let the panel choose. */
		value: string | null | undefined;
		/** What the panel said about the choice. */
		error?: string;
	}

	let { api, value = $bindable(), error }: Props = $props();

	const uid = $props.id();
	const AUTO = 'auto';
	const NONE = 'none';

	let groups = $state.raw<TemplateGroup[]>([]);

	// Without the list the panel still chooses, so a failure here stops nothing.
	onMount(() => {
		const request = new AbortController();
		void api.groups(request.signal).then((result) => {
			if (result.ok && !request.signal.aborted) groups = result.data;
		});
		return () => request.abort();
	});

	const options = $derived([
		{ value: AUTO, label: 'Panel chooses' },
		...groups.map((group) => ({ value: group.id, label: visibleText(group.name) })),
		{ value: NONE, label: 'No group' }
	]);
	const selected = $derived(value === undefined ? AUTO : (value ?? NONE));
</script>

<Field.Field>
	<Field.Label for="{uid}-group">Group</Field.Label>
	<Select.Root
		type="single"
		value={selected}
		onValueChange={(next) => (value = next === AUTO ? undefined : next === NONE ? null : next)}
	>
		<Select.Trigger
			id="{uid}-group"
			class="w-full"
			aria-invalid={error ? 'true' : undefined}
			aria-describedby={error ? `${uid}-group-error` : undefined}
		>
			{options.find((option) => option.value === selected)?.label}
		</Select.Trigger>
		<Select.Content>
			{#each options as option (option.value)}
				<Select.Item value={option.value} label={option.label}>{option.label}</Select.Item>
			{/each}
		</Select.Content>
	</Select.Root>
	{#if error}
		<Field.Error id="{uid}-group-error">{error}</Field.Error>
	{/if}
</Field.Field>
