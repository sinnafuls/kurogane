<!--
	A server's files page, fed by the panel. One instance serves one server.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { MediaQuery } from 'svelte/reactivity';
	import { filesApi } from '#lib/api/files.js';
	import { getServer, powerServer, type Failure, type Server } from '#lib/api/panel.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import { consoleServer } from '#lib/features/console/from-api.js';
	import { liveAccountHref, livePageHref, livePages } from '#lib/features/console/server-nav.js';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import type { PowerAction } from '#lib/features/console/types.js';
	import { mayLeave } from '#lib/features/members/leave.js';
	import LiveLeave from '#lib/features/members/live-leave.svelte';
	import { getSearch } from '#lib/features/search/search.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import FileTools from './file-tools.svelte';
	import FilesView from './files-view.svelte';
	import type { FilesServer } from './types.js';

	let { id }: { id: string } = $props();

	const POLL_MS = 5000;

	const session = getSession();
	const search = getSearch();
	const home = resolve('/(app)');
	// svelte-ignore state_referenced_locally
	const consoleHref = resolve('/(app)/servers/[id]', { id });
	// svelte-ignore state_referenced_locally
	const pageHref = livePageHref(id);
	// svelte-ignore state_referenced_locally
	const api = filesApi(id);
	const phone = new MediaQuery('(max-width: 767.98px)');

	let server = $state.raw<Server>();
	let problem = $state.raw<Failure>();
	let poller: Poller | undefined;

	async function load(signal?: AbortSignal) {
		const result = await getServer(id, signal);
		if (signal?.aborted) return;
		if (result.ok) {
			server = result.data;
			problem = undefined;
		} else if (result.code === 'unauthenticated') session.ended();
		else problem = result;
	}

	onMount(() => {
		void load();
		poller = pollWhileVisible(load, POLL_MS);
		return () => poller?.stop();
	});

	/** A refusal may mean that the session ended or that the server changed. */
	function failed(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
		else poller?.now();
	}

	const missing = $derived(
		problem?.code === 'not_found' ||
			problem?.code === 'forbidden' ||
			(server !== undefined && !server.permissions.includes('files.read'))
	);
	const header = $derived(server && consoleServer(server));
	const files: FilesServer | undefined = $derived.by(() => {
		if (!server) return undefined;
		const { state } = server.status;
		return {
			name: server.name,
			canWrite: server.permissions.includes('files.write'),
			sftpHref: server.permissions.includes('files.sftp') ? pageHref('sftp') : undefined,
			blocked:
				state === 'unknown'
					? 'offline'
					: state === 'created' || state === 'installing'
						? 'installing'
						: openChange(server.id)
							? 'changing'
							: undefined,
			running: state === 'running'
		};
	});

	// A member may leave from the server menu of any of its pages.
	let leaving = $state(false);
	const leavable = $derived(mayLeave(session.user, server));

	async function power(action: PowerAction) {
		const result = await powerServer(id, action);
		if (result.ok) poller?.now();
		else if (result.code === 'unauthenticated') session.ended();
		else toast.error(`Could not ${action} ${server?.name ?? 'the server'}. ${result.message}`);
	}
</script>

<svelte:head>
	{#if !missing}
		<title>{server ? `${server.name} · ` : ''}Files · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={session.user}
		{pageHref}
		current="files"
		pages={livePages('files', server?.permissions, server?.template.capabilities)}
		back={{ label: 'All servers', href: home }}
		breadcrumbs={[
			{ label: 'Servers', href: home },
			...(server ? [{ label: server.name, href: consoleHref }] : []),
			{ label: 'Files' }
		]}
		onSignOut={session.signOut}
		onSearch={search.open}
		accountHref={liveAccountHref()}
		title="Files"
		server={header}
		loading={!server && !problem}
		onPower={power}
		onLeave={leavable ? () => (leaving = true) : undefined}
		bare={phone.current && page.url.searchParams.has('file')}
	>
		{#if files}
			<FilesView {api} server={files} tools={FileTools} onFailure={failed} />
		{:else if problem}
			<Empty.Root role="alert">
				<Empty.Header>
					<Empty.Title><h2>Could not load the server</h2></Empty.Title>
					<Empty.Description>{problem.message}</Empty.Description>
				</Empty.Header>
				<Empty.Content>
					<Button variant="secondary" onclick={() => void load()}>Retry</Button>
				</Empty.Content>
			</Empty.Root>
		{/if}
	</ServerShell>

	{#if leavable && server}
		<LiveLeave bind:open={leaving} {id} name={server.name} />
	{/if}
{/if}
