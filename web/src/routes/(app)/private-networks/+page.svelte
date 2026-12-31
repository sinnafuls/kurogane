<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { usersApi, watching } from '#lib/api/accounts.js';
	import { listNodes, listServers } from '#lib/api/panel.js';
	import { privateNetworksApi } from '#lib/api/private-networks.js';
	import PrivateNetworksView from '#lib/features/private-networks/private-networks-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	const api = watching(privateNetworksApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const admin = session.user.is_admin ? { nodes: listNodes, users: usersApi.users } : undefined;
</script>

<svelte:head>
	<title>{pageTitle('Private networks')}</title>
</svelte:head>

<PrivateNetworksView {api} me={session.user} servers={(signal) => listServers(signal)} {admin} />
