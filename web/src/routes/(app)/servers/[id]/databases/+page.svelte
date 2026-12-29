<script lang="ts">
	import { page } from '$app/state';
	import { databasesApi } from '#lib/api/data.js';
	import DatabasesView from '#lib/features/databases/databases-view.svelte';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(databasesApi(id));
</script>

{#key id}
	<ServerPage {id} page="databases" title="Databases" permission="databases.read">
		{#snippet children(server, failed)}
			<DatabasesView {api} {server} isAdmin={session.user.is_admin} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
