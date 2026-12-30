<script lang="ts">
	import { page } from '$app/state';
	import { gameApi } from '#lib/api/game.js';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import CrashesView from '#lib/features/crashes/crashes-view.svelte';

	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(gameApi(id));
</script>

{#key id}
	<ServerPage
		{id}
		page="crashes"
		title="Crashes"
		permission="files.read"
		capability="minecraft-java"
	>
		{#snippet children(server, failed)}
			<CrashesView {api} {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
