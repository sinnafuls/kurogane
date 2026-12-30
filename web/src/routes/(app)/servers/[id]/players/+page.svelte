<script lang="ts">
	import { gameApi } from '#lib/api/game.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import PlayersView from '#lib/features/players/players-view.svelte';

	const context = getServerContext();
	const api = gameApi(context.id);
</script>

<PlayersView {api} server={context.loaded} onFailure={context.failed} />
