<script lang="ts">
	import { page } from '$app/state';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import { networkApi } from '#lib/features/network/api.js';
	import NetworkView from '#lib/features/network/network-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(networkApi(id));
</script>

{#key id}
	<ServerPage {id} page="network" title="Network" permission="network.read">
		{#snippet children(server, failed, refresh)}
			<NetworkView
				{api}
				{server}
				isAdmin={session.user.is_admin}
				onFailure={failed}
				onChanged={refresh}
			/>
		{/snippet}
	</ServerPage>
{/key}
