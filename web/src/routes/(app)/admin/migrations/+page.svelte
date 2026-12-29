<script lang="ts">
	import { resolve } from '$app/paths';
	import { watching } from '#lib/api/accounts.js';
	import { migrationsApi, type MigrationsApi } from '#lib/api/admin.js';
	import { listNodes } from '#lib/api/panel.js';
	import MigrationsView from '#lib/features/migrations/migrations-view.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const watched = watching(migrationsApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: MigrationsApi = {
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
		<title>Migration · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<MainShell current="migrations" breadcrumbs={[{ label: 'Admin' }, { label: 'Migration' }]}>
		<MigrationsView
			{api}
			nodes={listNodes}
			serverHref={(id) => resolve('/(app)/servers/[id]', { id })}
		/>
	</MainShell>
{/if}
