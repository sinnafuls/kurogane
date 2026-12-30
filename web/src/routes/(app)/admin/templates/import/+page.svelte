<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { goto } from '$app/navigation';
	import { toast } from 'svelte-sonner';
	import type { Failure } from '#lib/api/panel.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { templatesApi } from '#lib/features/templates/api.js';
	import EggImportView from '#lib/features/templates/egg-import-view.svelte';
	import { templateHrefs } from '#lib/features/templates/hrefs.js';

	const session = getSession();
	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	const admin = session.user.is_admin;

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if admin}
		<title>{pageTitle('Import egg')}</title>
	{/if}
</svelte:head>

{#if !admin}
	<NotFound />
{:else}
	<EggImportView
		api={templatesApi}
		hrefs={templateHrefs}
		onFailure={watchSession}
		onAdded={async (details) => {
			toast(`${visibleText(details.template.name)} added`);
			await goto(templateHrefs.list);
		}}
	/>
{/if}
