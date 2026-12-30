<script lang="ts">
	import { backupsApi } from '#lib/api/data.js';
	import { filesApi } from '#lib/api/files.js';
	import { gameApi } from '#lib/api/game.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import WorldsView from '#lib/features/worlds/worlds-view.svelte';

	const context = getServerContext();
	const api = gameApi(context.id);
	const files = filesApi(context.id);
	const backups = backupsApi(context.id);
</script>

<WorldsView {api} {files} {backups} server={context.loaded} onFailure={context.failed} />
