<script lang="ts">
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import SoftwareView from '#lib/features/software/software-view.svelte';

	const context = getServerContext();
</script>

<SoftwareView server={context.loaded} onFailure={context.failed} />
