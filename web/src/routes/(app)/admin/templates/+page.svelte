<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import type { Failure, Template, TemplateGroup } from '#lib/api/panel.js';
	import NotFound from '#lib/features/shell/not-found.svelte';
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
	let groups = $state.raw<TemplateGroup[]>([]);

	let request: AbortController | undefined;

	/** `quiet` keeps what is on screen until the answer is here, as after a change. */
	async function load(quiet = false) {
		request?.abort();
		const own = (request = new AbortController());
		if (!quiet) status = 'loading';
		const [result, groupList] = await Promise.all([
			templatesApi.list(own.signal),
			templatesApi.groups(own.signal)
		]);
		if (own.signal.aborted) return;
		if (!result.ok || !groupList.ok) {
			const failed = !result.ok ? result : groupList;
			if (!failed.ok) watchSession(failed);
			status = !failed.ok && failed.code === 'not_found' ? 'missing' : 'error';
			return;
		}
		templates = result.data.items;
		partial = result.data.more;
		groups = groupList.data;
		status = 'ready';
	}

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	onMount(() => {
		if (admin) void load();
		return () => request?.abort();
	});

	const missing = $derived(!admin || status === 'missing');

	async function remove(template: Template) {
		const result = await templatesApi.remove(template.id);
		if (result.ok) {
			templates = templates.filter((item) => item.id !== template.id);
			// A group holds one template fewer.
			void load(true);
		} else watchSession(result);
		return result;
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Templates')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<TemplatesView
		status={status === 'missing' ? 'error' : status}
		{templates}
		{groups}
		{partial}
		api={templatesApi}
		onChanged={() => load(true)}
		onFailure={watchSession}
		onRetry={() => void load()}
		hrefs={templateHrefs}
		catalogueHref={resolve('/(app)/admin/templates/catalogue')}
		importHref={resolve('/(app)/admin/templates/import')}
		newHref={resolve('/(app)/admin/templates/new')}
		{remove}
	/>
{/if}
