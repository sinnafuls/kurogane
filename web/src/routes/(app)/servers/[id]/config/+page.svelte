<script lang="ts">
	import { page } from '$app/state';
	import { gameApi } from '#lib/api/game.js';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import ConfigView from '#lib/features/config/config-view.svelte';

	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(gameApi(id));
</script>

{#key id}
	<ServerPage {id} page="config" title="Config" permission="files.read">
		{#snippet children(server, failed)}
			<ConfigView {api} {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
