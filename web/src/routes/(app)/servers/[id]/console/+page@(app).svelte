<script lang="ts">
	import { page } from '$app/state';
	import ConsoleWindow from '#lib/features/console/console-window.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<ConsoleWindow {id} />
{/key}
