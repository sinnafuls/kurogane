<script lang="ts">
	import { page } from '$app/state';
	import { serverDomainsApi } from '#lib/api/domains.js';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import ServerAddresses from '#lib/features/domains/server-addresses.svelte';
	import { networkApi } from '#lib/features/network/api.js';
	import NetworkView from '#lib/features/network/network-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(networkApi(id));
	const domains = $derived(serverDomainsApi(id));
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
			<ServerAddresses api={domains} {server} username={session.user.username} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
