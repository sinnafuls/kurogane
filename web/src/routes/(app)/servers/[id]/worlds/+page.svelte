<script lang="ts">
	import { page } from '$app/state';
	import { gameApi } from '#lib/api/game.js';
	import { backupsApi } from '#lib/api/data.js';
	import { filesApi } from '#lib/api/files.js';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import WorldsView from '#lib/features/worlds/worlds-view.svelte';

	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(gameApi(id));
	const files = $derived(filesApi(id));
	const backups = $derived(backupsApi(id));
</script>

{#key id}
	<ServerPage {id} page="worlds" title="Worlds" permission="files.read" capability="minecraft-java">
		{#snippet children(server, failed)}
			<WorldsView {api} {files} {backups} {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
