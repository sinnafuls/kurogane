<script lang="ts">
	import { page } from '$app/state';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import ModsView from '#lib/features/content/mods-view.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<ServerPage
		{id}
		page="mods"
		title={(server) => (server?.template.capabilities.includes('plugins') ? 'Plugins' : 'Mods')}
		permission="files.read"
		capability={['mods', 'plugins', 'palworld', 'minecraft-java']}
	>
		{#snippet children(server, failed, refresh)}
			<ModsView {server} onFailure={failed} {refresh} />
		{/snippet}
	</ServerPage>
{/key}
