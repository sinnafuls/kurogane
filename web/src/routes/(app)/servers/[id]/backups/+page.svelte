<script lang="ts">
	import { page } from '$app/state';
	import { backupsApi } from '#lib/api/data.js';
	import BackupsView from '#lib/features/backups/backups-view.svelte';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(backupsApi(id));
</script>

{#key id}
	<ServerPage {id} page="backups" title="Backups" permission="backups.read">
		{#snippet children(server, failed)}
			<BackupsView {api} {server} isAdmin={session.user.is_admin} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
