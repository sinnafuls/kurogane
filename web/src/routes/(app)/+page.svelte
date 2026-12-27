<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { LiveServers } from '#lib/features/servers/live-servers.svelte.js';
	import ServerList from '#lib/features/servers/server-list.svelte';
	import type { PowerAction, ServerSummary } from '#lib/features/servers/types.js';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const admin = session.user.is_admin;

	const live = new LiveServers({ admin, onSessionEnded: session.ended });
	onMount(() => live.start());

	let list = $state<ReturnType<typeof ServerList>>();

	// A server's state is unknown exactly while its node cannot be reached.
	const offlineNodes = $derived([
		...new Set(
			live.servers.filter((server) => server.state === 'unknown').map((server) => server.node)
		)
	]);

	async function power(server: ServerSummary, action: PowerAction) {
		const result = await live.power(server.id, action);
		if (!result || result.ok || result.code === 'unauthenticated') return;
		toast.error(`Could not ${action} ${server.name}. ${result.message}`);
	}
</script>

<svelte:head>
	<title>Servers · Kurogane</title>
</svelte:head>

<MainShell
	current="servers"
	breadcrumbs={[{ label: 'Servers' }]}
	onSearch={() => list?.focusFilter()}
>
	<ServerList
		bind:this={list}
		status={live.status}
		servers={live.servers}
		fleet={live.fleet}
		serverHref={(server) => resolve('/(app)/servers/[id]', { id: server.id })}
		{offlineNodes}
		emptyDescription={admin
			? 'No server has been created on this panel yet.'
			: 'Servers you have access to show up here.'}
		staleSince={live.staleSince}
		partial={live.partial}
		onRetry={() => live.retry()}
		onPower={power}
	/>
</MainShell>
