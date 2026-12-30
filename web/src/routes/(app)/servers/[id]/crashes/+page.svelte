<script lang="ts">
	import { gameApi } from '#lib/api/game.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import CrashesView from '#lib/features/crashes/crashes-view.svelte';

	const context = getServerContext();
	const api = gameApi(context.id);
</script>

<CrashesView {api} server={context.loaded} onFailure={context.failed} />
