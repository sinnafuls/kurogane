<script lang="ts">
	import { gameApi } from '#lib/api/game.js';
	import ConfigView from '#lib/features/config/config-view.svelte';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';

	const context = getServerContext();
	const api = gameApi(context.id);
</script>

<ConfigView {api} server={context.loaded} onFailure={context.failed} />
