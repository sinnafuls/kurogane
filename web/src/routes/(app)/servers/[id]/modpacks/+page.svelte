<script lang="ts">
	import { page } from '$app/state';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import ModpacksView from '#lib/features/content/modpacks-view.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<!-- A part of Mods or Plugins, so the menu marks that. -->
	<ServerPage {id} page="mods" title="Modpacks" permission="files.read" capability="minecraft-java">
		{#snippet children(server, failed)}
			<ModpacksView {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
