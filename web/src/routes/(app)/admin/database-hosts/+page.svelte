<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { watching } from '#lib/api/accounts.js';
	import { databaseHostsApi, type DatabaseHostsApi } from '#lib/api/data.js';
	import { listNodes } from '#lib/api/panel.js';
	import HostsView from '#lib/features/databases/hosts-view.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const watched = watching(databaseHostsApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: DatabaseHostsApi = {
		...watched,
		list: async (signal) => {
			const result = await watched.list(signal);
			// The panel answers so to someone who is no longer an admin.
			if (!result.ok && result.code === 'not_found') missing = true;
			return result;
		}
	};
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Database hosts')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<HostsView {api} nodes={listNodes} />
{/if}
