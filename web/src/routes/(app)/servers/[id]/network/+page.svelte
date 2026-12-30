<script lang="ts">
	import { serverDomainsApi } from '#lib/api/domains.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import ServerAddresses from '#lib/features/domains/server-addresses.svelte';
	import { networkApi } from '#lib/features/network/api.js';
	import NetworkView from '#lib/features/network/network-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const context = getServerContext();
	const api = networkApi(context.id);
	const domains = serverDomainsApi(context.id);
</script>

<NetworkView
	{api}
	server={context.loaded}
	isAdmin={session.user.is_admin}
	onFailure={context.failed}
	onChanged={context.refresh}
/>
<ServerAddresses
	api={domains}
	server={context.loaded}
	username={session.user.username}
	onFailure={context.failed}
/>
