<!--
	The templates list of design 20 with sample data. Loaded only under `vite dev`.
	`?state=loading|empty|error|hostile|in-use` shows the other states.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import type { Template, TemplateGroup } from '#lib/api/panel.js';
	import TemplatesView from '#lib/features/templates/templates-view.svelte';
	import { previewHrefs } from './hrefs.js';
	import PreviewShell from './preview-shell.svelte';
	import { sampleTemplates } from './sample.js';

	const variants = [
		{ state: null, label: 'Ready' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'empty', label: 'Empty' },
		{ state: 'error', label: 'Error' },
		{ state: 'hostile', label: 'Hostile text' },
		{ state: 'in-use', label: 'Delete refused' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const api = sampleTemplates(variant);

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let templates = $state.raw<Template[]>([]);
	let groups = $state.raw<TemplateGroup[]>([]);

	async function load(quiet = false) {
		if (!quiet) status = 'loading';
		const [result, groupList] = await Promise.all([api.list(), api.groups()]);
		if (!result.ok || !groupList.ok) {
			status = 'error';
			return;
		}
		templates = result.data.items;
		groups = groupList.data;
		status = 'ready';
	}

	void load();

	async function remove(template: Template) {
		const result = await api.remove(template.id);
		if (result.ok) templates = templates.filter((item) => item.id !== template.id);
		return result;
	}
</script>

<svelte:head>
	<title>Templates · Kurogane</title>
</svelte:head>

<PreviewShell breadcrumbs={[{ label: 'Admin' }, { label: 'Templates' }]} {variants}>
	<TemplatesView
		{status}
		{templates}
		{groups}
		{api}
		onChanged={() => load(true)}
		onRetry={() => void load()}
		hrefs={previewHrefs}
		importHref={resolve('/(dev)/preview/templates/import')}
		newHref={resolve('/(dev)/preview/templates/edit')}
		{remove}
	/>
</PreviewShell>
