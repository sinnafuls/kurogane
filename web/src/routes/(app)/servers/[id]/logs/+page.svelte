<script lang="ts">
	import { gameApi } from '#lib/api/game.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import LogsView from '#lib/features/logs/logs-view.svelte';

	const context = getServerContext();
	const api = gameApi(context.id);
</script>

<LogsView {api} server={context.loaded} onFailure={context.failed} />
