<script lang="ts">
	import { page } from '$app/state';
	import StartupPage from '#lib/features/startup/startup-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<StartupPage {id} />
{/key}
