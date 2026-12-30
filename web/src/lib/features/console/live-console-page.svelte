<!-- A server's console page, fed by the panel. One instance serves one server. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { mayLeave } from '#lib/features/members/leave.js';
	import LiveLeave from '#lib/features/members/live-leave.svelte';
	import { getSearch } from '#lib/features/search/search.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import ConsoleView from './console-view.svelte';
	import { downloadLog } from './download.js';
	import { consoleServer } from './from-api.js';
	import { LiveConsole } from './live-console.svelte.js';
	import ReinstallDialog from './reinstall-dialog.svelte';
	import { liveAccountHref, livePageHref, livePages } from './server-nav.js';
	import ServerShell from './server-shell.svelte';
	import type { PowerAction } from './types.js';

	let { id }: { id: string } = $props();

	const session = getSession();
	const search = getSearch();
	const home = resolve('/(app)');
	// svelte-ignore state_referenced_locally
	const pageHref = livePageHref(id);

	// svelte-ignore state_referenced_locally
	const live = new LiveConsole({
		serverId: id,
		admin: session.user.is_admin,
		onSessionEnded: session.ended,
		onRefused: (_code, detail) =>
			toast.error(`The command was not sent. ${detail || 'The panel did not accept it.'}`)
	});
	onMount(() => live.start());

	const status = $derived(live.phase === 'missing' ? 'error' : live.phase);
	const server = $derived(
		live.phase === 'ready' && live.server ? consoleServer(live.server, live.job) : undefined
	);

	let reinstalling = $state(false);

	// A member may leave from the server menu of any of its pages.
	let leaving = $state(false);
	const leavable = $derived(mayLeave(session.user, live.server));

	async function power(action: PowerAction) {
		const result = await live.power(action);
		if (!result || result.ok || result.code === 'unauthenticated') return;
		toast.error(`Could not ${action} ${server?.name ?? 'the server'}. ${result.message}`);
	}

	function send(command: string) {
		const outcome = live.send(command);
		if (outcome === 'invalid') {
			toast.error('A command is one line of at most 1024 characters.');
		} else if (outcome === 'offline') {
			toast.error('The command was not sent. The console is not connected.');
		}
	}

	function download() {
		if (server) downloadLog(server.name, live.entries);
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if live.phase !== 'missing'}
		<title>{server ? `${server.name} · ` : ''}Console · Kurogane</title>
	{/if}
</svelte:head>

{#if live.phase === 'missing'}
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={session.user}
		{pageHref}
		current="console"
		pages={livePages('console', live.server?.permissions, live.server?.template.capabilities)}
		back={{ label: 'All servers', href: home }}
		breadcrumbs={[
			{ label: 'Servers', href: home },
			...(server ? [{ label: server.name, href: pageHref('console') }] : []),
			{ label: 'Console' }
		]}
		onSignOut={session.signOut}
		onSearch={search.open}
		accountHref={liveAccountHref()}
		title="Console"
		{server}
		loading={status === 'loading'}
		onPower={power}
		onLeave={leavable ? () => (leaving = true) : undefined}
		onDownload={download}
		onReinstall={() => (reinstalling = true)}
	>
		<ConsoleView
			{status}
			{server}
			stats={live.stats}
			entries={live.entries}
			connection={live.connection}
			job={live.job}
			onSend={send}
			onRetry={() => live.retry()}
			onDownload={download}
			onReinstall={() => (reinstalling = true)}
			onReconnect={() => live.reconnect()}
		/>
	</ServerShell>

	{#if leavable && live.server}
		<LiveLeave bind:open={leaving} {id} name={live.server.name} />
	{/if}

	{#if server}
		<ReinstallDialog
			bind:open={reinstalling}
			name={server.name}
			reinstall={(name) => live.reinstall(name)}
		/>
	{/if}
{/if}
