<!-- The domains that one token sees, asked of Cloudflare. Draw it anew for another token. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import type { DnsZone } from '#lib/api/domains.js';
	import type { Result } from '#lib/api/panel.js';
	import SelectField from '#lib/components/app/select-field.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';

	interface Props {
		load: () => Promise<Result<DnsZone[]>>;
		value: string;
		error?: string;
	}

	let { load, value = $bindable(''), error }: Props = $props();

	let zones = $state.raw<DnsZone[]>();
	let problem = $state('');

	onMount(() => {
		let gone = false;
		value = '';
		void load().then((result) => {
			if (gone) return;
			if (result.ok) {
				zones = result.data;
				value = zones[0]?.zone_id ?? '';
			} else problem = result.message;
		});
		return () => (gone = true);
	});
</script>

<SelectField
	label="Domain at Cloudflare"
	bind:value
	error={problem || error}
	hint={zones?.length === 0 ? 'The token sees no domain.' : undefined}
	disabled={!zones}
>
	{#if !zones}
		<option value="">{problem ? 'Not available' : 'Asking Cloudflare…'}</option>
	{/if}
	{#each zones ?? [] as zone (zone.zone_id)}
		<option value={zone.zone_id}>{visibleText(zone.domain)}</option>
	{/each}
</SelectField>
