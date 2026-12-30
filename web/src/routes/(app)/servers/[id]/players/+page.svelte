<script lang="ts">
	import { page } from '$app/state';
	import { gameApi } from '#lib/api/game.js';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import PlayersView from '#lib/features/players/players-view.svelte';

	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(gameApi(id));
</script>

{#key id}
	<ServerPage
		{id}
		page="players"
		title="Players"
		permission="files.read"
		capability="minecraft-java"
	>
		{#snippet children(server, failed)}
			<PlayersView {api} {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
