<script lang="ts">
	import { page } from '$app/state';
	import NodePage from '#lib/features/nodes/node-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

<!-- What was typed for one node is never shown for another. -->
{#key id}
	<NodePage {id} />
{/key}
