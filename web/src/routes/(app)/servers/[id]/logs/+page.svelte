<script lang="ts">
	import { page } from '$app/state';
	import { gameApi } from '#lib/api/game.js';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import LogsView from '#lib/features/logs/logs-view.svelte';

	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(gameApi(id));
</script>

{#key id}
	<ServerPage {id} page="logs" title="Logs" permission="files.read">
		{#snippet children(server, failed)}
			<LogsView {api} {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
