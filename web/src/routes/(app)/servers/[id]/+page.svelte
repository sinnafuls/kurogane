<script lang="ts">
	import { page } from '$app/state';
	import LiveConsolePage from '#lib/features/console/live-console-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

<!-- Another server is another page: nothing of the first one's console carries over. -->
{#key id}
	<LiveConsolePage {id} />
{/key}
