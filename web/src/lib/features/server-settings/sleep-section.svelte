<!-- Stopping a server that nobody plays on, where the kind of server can be asked who does. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Server } from '#lib/api/panel.js';
	import TextField from '#lib/components/app/text-field.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import type { SettingsApi } from './api.js';
	import SettingsSection from './settings-section.svelte';

	interface Props {
		api: SettingsApi;
		server: Server;
		onChanged: () => void;
	}

	let { api, server, onChanged }: Props = $props();

	const uid = $props.id();
	const mayChange = $derived(server.permissions.includes('network.write'));

	/** Undefined until the panel has answered, and where this server cannot sleep. */
	let stored = $state.raw<number | null>();
	let problem = $state('');
	let sleeps = $state(false);
	let minutes = $state('');
	let error = $state('');
	let saving = $state(false);

	function show(after: number | null) {
		stored = after;
		sleeps = after !== null;
		minutes = String(after ?? 30);
	}

	async function load() {
		problem = '';
		const result = await api.sleep();
		if (!result.ok) problem = result.message;
		else if (result.data.available) show(result.data.after_minutes);
	}

	onMount(() => void load());

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		error = '';
		const after = Number(minutes.trim());
		if (sleeps && !(/^\d+$/.test(minutes.trim()) && after >= 5 && after <= 1440)) {
			error = 'A whole number from 5 to 1440.';
			return;
		}
		saving = true;
		const result = await api.setSleep(sleeps ? after : null);
		saving = false;
		if (result.ok) {
			show(result.data.after_minutes);
			toast('Sleep setting saved');
			onChanged();
		} else if (result.code !== 'unauthenticated') {
			error = result.fields.after_minutes ?? result.message;
		}
	}
</script>

{#if stored !== undefined || problem}
	<SettingsSection
		title="Sleep when empty"
		description="The server is stopped when nobody has played for a while, and starts again when someone joins."
	>
		{#if problem}
			<div class="flex flex-col items-start gap-2 text-[13px]" role="alert">
				<p>Could not load the sleep setting. {problem}</p>
				<Button variant="secondary" onclick={() => void load()}>Retry</Button>
			</div>
		{:else if !mayChange}
			<p class="text-[13px] text-text-secondary">
				{stored === null
					? 'This server never sleeps.'
					: `This server sleeps after ${stored} minutes with nobody playing.`}
			</p>
		{:else}
			<form novalidate onsubmit={save} class="flex flex-col items-start gap-3">
				<label class="flex items-center gap-2 text-[13px] pointer-coarse:min-h-11">
					<Checkbox id="{uid}-sleeps" bind:checked={sleeps} />
					Sleep when nobody plays
				</label>
				{#if sleeps}
					<TextField
						label="Minutes with nobody playing"
						type="number"
						mono
						bind:value={minutes}
						{error}
						hint="From 5 to 1440."
					/>
				{:else if error}
					<p class="text-[13px] text-danger" role="alert">{error}</p>
				{/if}
				<Button type="submit" loading={saving}>Save</Button>
			</form>
		{/if}
	</SettingsSection>
{/if}
