<!-- The panel's own name, colours and pictures, for admins. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Failure } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Segments from '#lib/components/app/segments.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { OWN_NAME, showBranding, type Branding } from '#lib/branding.svelte.js';
	import AccentField from './accent-field.svelte';
	import { brandingApi } from './api.js';
	import PictureField from './picture-field.svelte';

	let { onSessionEnded }: { onSessionEnded: () => void } = $props();

	const themes: { value: Branding['default_theme']; label: string }[] = [
		{ value: 'dark', label: 'Dark' },
		{ value: 'light', label: 'Light' },
		{ value: 'system', label: 'System' }
	];

	let saved = $state.raw<Branding>();
	let failure = $state.raw<Failure>();
	let form = $state({
		name: '',
		accent_dark: '',
		accent_light: '',
		default_theme: 'dark' as Branding['default_theme']
	});
	let errors = $state<Record<string, string>>({});
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let saving = $state(false);
	let formElement = $state<HTMLFormElement | null>(null);

	let request: AbortController | undefined;

	function show(next: Branding) {
		saved = next;
		form = {
			name: next.name === OWN_NAME ? '' : next.name,
			accent_dark: next.accent_dark ?? '',
			accent_light: next.accent_light ?? '',
			default_theme: next.default_theme
		};
	}

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await brandingApi.get(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) show(result.data);
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		saving = true;
		errors = {};
		message = '';
		const result = await brandingApi.update({
			name: form.name.trim() || null,
			accent_dark: form.accent_dark.trim() || null,
			accent_light: form.accent_light.trim() || null,
			default_theme: form.default_theme
		});
		saving = false;
		if (result.ok) {
			showBranding(result.data);
			show(result.data);
			toast('Branding saved');
			return;
		}
		if (result.code === 'unauthenticated') onSessionEnded();
		errors = result.fields;
		message = result.message;
		attempt += 1;
		queueMicrotask(() => formElement?.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
	}
</script>

<PageHeader
	title="Branding"
	description="The name, colours and pictures this panel is shown with."
/>

<LoadState what="branding" {failure} loading={!saved} onRetry={load}>
	<form
		bind:this={formElement}
		novalidate
		onsubmit={save}
		class="flex max-w-[720px] flex-col gap-5"
	>
		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}
		<div class="max-w-[360px]">
			<TextField
				label="Name"
				bind:value={form.name}
				maxlength={40}
				placeholder={OWN_NAME}
				error={errors.name}
				hint="Empty is {OWN_NAME}."
			/>
		</div>
		<div class="flex flex-col items-start gap-1.5">
			<span class="text-sm font-medium">Default theme</span>
			<Segments label="Default theme" options={themes} bind:value={form.default_theme} />
			<p class="text-[13px] text-text-secondary">
				For people who have not chosen one on their account page.
			</p>
		</div>
		<div class="grid gap-5 sm:grid-cols-2">
			<AccentField theme="dark" bind:value={form.accent_dark} error={errors.accent_dark} />
			<AccentField theme="light" bind:value={form.accent_light} error={errors.accent_light} />
		</div>
		<div>
			<Button type="submit" loading={saving}>Save</Button>
		</div>
	</form>

	<div class="flex max-w-[720px] flex-col gap-6 border-t border-border pt-5">
		<PictureField
			part="logo"
			title="Logo"
			hint="Takes the place of the Fe tile. A PNG of at most 1 MiB and 1024 by 1024 pixels."
			src={saved?.logo ?? null}
			onSaved={(next) => (saved = next)}
			{onSessionEnded}
		/>
		<PictureField
			part="icon"
			title="Icon"
			hint="The icon of the browser tab. A square PNG of at most 1 MiB and 1024 by 1024 pixels."
			src={saved?.icon ?? null}
			onSaved={(next) => (saved = next)}
			{onSessionEnded}
		/>
	</div>
</LoadState>
