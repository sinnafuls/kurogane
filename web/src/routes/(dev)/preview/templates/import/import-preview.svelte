<!--
	Importing an egg, as in design 21, with sample data. Loaded only under `vite dev`.
	`?state=choose|refused|not-an-egg|hostile|yaml-error|check-error` shows the other states;
	the plain one begins at the report.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import EggImportView from '#lib/features/templates/egg-import-view.svelte';
	import { previewHrefs } from '../hrefs.js';
	import PreviewShell from '../preview-shell.svelte';
	import { hostileFileName, hostileImport, sampleTemplates, valheimImport } from '../sample.js';

	const variants = [
		{ state: null, label: 'Report' },
		{ state: 'choose', label: 'Choose the egg' },
		{ state: 'refused', label: 'Egg refused' },
		{ state: 'not-an-egg', label: 'Not an egg' },
		{ state: 'hostile', label: 'Hostile text' },
		{ state: 'yaml-error', label: 'YAML mistake' },
		{ state: 'check-error', label: 'Failed check' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const api = sampleTemplates(variant);
	const choosing = variant === 'choose' || variant === 'refused' || variant === 'not-an-egg';
	const start = choosing
		? undefined
		: variant === 'hostile'
			? { result: hostileImport, from: hostileFileName }
			: { result: valheimImport, from: 'egg-valheim.json' };
</script>

<svelte:head>
	<title>Import egg · Kurogane</title>
</svelte:head>

<PreviewShell
	breadcrumbs={[{ label: 'Templates', href: previewHrefs.list }, { label: 'Import egg' }]}
	{variants}
>
	<EggImportView
		{api}
		hrefs={previewHrefs}
		{start}
		onAdded={async (details) => {
			toast(`${details.template.name} added`);
			await goto(previewHrefs.list);
		}}
	/>
</PreviewShell>
