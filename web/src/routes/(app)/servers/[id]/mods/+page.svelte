<script lang="ts">
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import ModsView from '#lib/features/content/mods-view.svelte';

	const context = getServerContext();
</script>

<ModsView server={context.loaded} onFailure={context.failed} refresh={context.refresh} />
