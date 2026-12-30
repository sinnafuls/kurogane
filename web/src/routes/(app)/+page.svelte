<script lang="ts">
	import { resolve } from '$app/paths';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { bulkServers, type BulkRequest } from '#lib/api/panel.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { LiveServers } from '#lib/features/servers/live-servers.svelte.js';
	import ServerList from '#lib/features/servers/server-list.svelte';
	import type { PowerAction, ServerSummary } from '#lib/features/servers/types.js';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const admin = session.user.is_admin;

	const live = new LiveServers({ admin, onSessionEnded: session.ended });
	onMount(() => live.start());

	// A server's state is unknown exactly while its node cannot be reached.
	const offlineNodes = $derived([
		...new Set(
			live.servers.filter((server) => server.state === 'unknown').map((server) => server.node)
		)
	]);

	async function bulk(body: BulkRequest) {
		const result = await bulkServers(body);
		if (result.ok) live.refresh();
		else if (result.code === 'unauthenticated') session.ended();
		return result;
	}

	async function power(server: ServerSummary, action: PowerAction) {
		const result = await live.power(server.id, action);
		if (!result || result.ok || result.code === 'unauthenticated') return;
		toast.error(`Could not ${action} ${server.name}. ${result.message}`);
	}
</script>

<svelte:head>
	<title>Servers · Kurogane</title>
</svelte:head>

{#snippet newServer()}
	<Button href={resolve('/(app)/servers/new')}>
		<PlusIcon aria-hidden="true" />
		<span>New<span class="max-md:sr-only">&nbsp;server</span></span>
	</Button>
{/snippet}

<MainShell current="servers" breadcrumbs={[{ label: 'Servers' }]}>
	<ServerList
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
		tag={live.tag}
		tags={live.tags}
		onTag={(tag) => live.filterByTag(tag)}
		onPower={power}
		onBulk={bulk}
		actions={admin ? newServer : undefined}
	/>
</MainShell>
