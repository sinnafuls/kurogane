<!-- What an admin sets for an extension, from the fields of its manifest. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { extensionsApi, type Extension } from '#lib/api/extensions.js';
	import type { Failure } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';

	interface Props {
		open: boolean;
		extension: Extension | undefined;
		onSaved: (extension: Extension) => void;
		onFailure: (failure: Failure) => void;
	}

	let { open = $bindable(false), extension, onSaved, onFailure }: Props = $props();

	const uid = $props.id();

	let values = $state<Record<string, string>>({});
	let checked = $state<Record<string, boolean>>({});
	let errors = $state<Record<string, string>>({});

	$effect(() => {
		if (!open) return;
		untrack(() => {
			values = {};
			checked = {};
			for (const field of extension?.setting_fields ?? []) {
				const value = extension?.settings[field.key] ?? field.default;
				if (field.kind === 'boolean') checked[field.key] = value === true;
				else values[field.key] = String(value ?? '');
			}
		});
	});

	async function save() {
		if (!extension) return undefined;
		const settings: Record<string, unknown> = {};
		const wrong: Record<string, string> = {};
		for (const field of extension.setting_fields) {
			if (field.kind === 'boolean') settings[field.key] = checked[field.key];
			else if (field.kind === 'number') {
				const text = (values[field.key] ?? '').trim();
				const number = Number(text);
				if (!text || !Number.isFinite(number)) wrong[field.key] = 'Enter a number.';
				else settings[field.key] = number;
			} else settings[field.key] = values[field.key] ?? '';
		}
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await extensionsApi.update(extension.id, { settings });
		if (result.ok) {
			onSaved(result.data);
			return result;
		}
		onFailure(result);
		// The panel names a field as it was sent.
		const fields = Object.fromEntries(
			Object.entries(result.fields).map(([key, text]) => [key.replace(/^settings\./, ''), text])
		);
		return { ...result, fields };
	}
</script>

<FormDialog
	bind:open
	bind:errors
	title="{visibleText(extension?.name ?? '')} settings"
	description="Everyone who uses the extension is affected. Do not put secrets here."
	action="Save settings"
	submit={save}
>
	{#each extension?.setting_fields ?? [] as field (field.key)}
		{#if field.kind === 'boolean'}
			<div class="flex items-center gap-2">
				<!-- The values are filled in after the first render, so none may be bound bare. -->
				<Checkbox
					id="{uid}-{field.key}"
					bind:checked={() => checked[field.key] ?? false, (value) => (checked[field.key] = value)}
				/>
				<label for="{uid}-{field.key}" class="text-sm wrap-anywhere">
					{visibleText(field.label)}
				</label>
			</div>
		{:else}
			<TextField
				label={visibleText(field.label)}
				type={field.kind === 'number' ? 'number' : 'text'}
				maxlength={field.kind === 'text' ? 1000 : undefined}
				bind:value={() => values[field.key] ?? '', (value) => (values[field.key] = value)}
				error={errors[field.key]}
			/>
		{/if}
	{/each}
</FormDialog>
