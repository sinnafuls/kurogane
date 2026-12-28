<script lang="ts">
	import { goto } from '$app/navigation';
	import { toast } from 'svelte-sonner';
	import type { Failure } from '#lib/api/panel.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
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
		<title>Import egg · Kurogane</title>
	{/if}
</svelte:head>

{#if !admin}
	<ErrorPage status={404} />
{:else}
	<MainShell
		current="templates"
		breadcrumbs={[{ label: 'Templates', href: templateHrefs.list }, { label: 'Import egg' }]}
	>
		<EggImportView
			api={templatesApi}
			hrefs={templateHrefs}
			onFailure={watchSession}
			onAdded={async (details) => {
				toast(`${visibleText(details.template.name)} added`);
				await goto(templateHrefs.list);
			}}
		/>
	</MainShell>
{/if}
