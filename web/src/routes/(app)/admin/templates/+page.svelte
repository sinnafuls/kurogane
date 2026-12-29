<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import type { Template } from '#lib/api/panel.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { templatesApi } from '#lib/features/templates/api.js';
	import { templateHrefs } from '#lib/features/templates/hrefs.js';
	import TemplatesView from '#lib/features/templates/templates-view.svelte';

	const session = getSession();
	const admin = session.user.is_admin;

	/** `missing` when the panel says there is no such page for this viewer. */
	let status = $state<'loading' | 'ready' | 'error' | 'missing'>('loading');
	let templates = $state.raw<Template[]>([]);
	let partial = $state(false);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		const result = await templatesApi.list(own.signal);
		if (own.signal.aborted) return;
		if (!result.ok) {
			if (result.code === 'unauthenticated') session.ended();
			else status = result.code === 'not_found' ? 'missing' : 'error';
			return;
		}
		templates = result.data.items;
		partial = result.data.more;
		status = 'ready';
	}

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	onMount(() => {
		if (admin) void load();
		return () => request?.abort();
	});

	const missing = $derived(!admin || status === 'missing');

	async function remove(template: Template) {
		const result = await templatesApi.remove(template.id);
		if (result.ok) templates = templates.filter((item) => item.id !== template.id);
		else if (result.code === 'unauthenticated') session.ended();
		return result;
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>Templates · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<MainShell current="templates" breadcrumbs={[{ label: 'Admin' }, { label: 'Templates' }]}>
		<TemplatesView
			status={status === 'missing' ? 'error' : status}
			{templates}
			{partial}
			onRetry={() => void load()}
			hrefs={templateHrefs}
			catalogueHref={resolve('/(app)/admin/templates/catalogue')}
			importHref={resolve('/(app)/admin/templates/import')}
			newHref={resolve('/(app)/admin/templates/new')}
			{remove}
		/>
	</MainShell>
{/if}
