<script lang="ts">
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import ModpacksView from '#lib/features/content/modpacks-view.svelte';

	const context = getServerContext();
</script>

<ModpacksView server={context.loaded} onFailure={context.failed} />
