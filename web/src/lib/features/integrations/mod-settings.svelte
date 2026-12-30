<!-- Both sections about mods, from the one answer that holds them. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { integrationsApi, type Integrations } from '#lib/api/integrations.js';
	import type { Failure } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import Availability from './availability.svelte';
	import ModSources from './mod-sources.svelte';

	let { onFailure }: { onFailure: (failure: Failure) => void } = $props();

	let settings = $state.raw<Integrations>();
	let failure = $state.raw<Failure>();

	async function load() {
		failure = undefined;
		const result = await integrationsApi.get();
		if (result.ok) settings = result.data;
		else {
			onFailure(result);
			failure = result;
		}
	}

	onMount(() => void load());
</script>

<LoadState what="mod sources" {failure} loading={!settings} onRetry={load}>
	{#if settings}
		<ModSources
			sources={settings.sources}
			{onFailure}
			onSaved={(saved) =>
				(settings = settings && {
					...settings,
					sources: settings.sources.map((one) => (one.source === saved.source ? saved : one))
				})}
		/>
		<Availability {settings} {onFailure} onSaved={(saved) => (settings = saved)} />
	{/if}
</LoadState>
