<!--
	A server's Startup page, fed by the panel. One instance serves one server.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		getServer,
		powerServer,
		reinstallServer,
		type Failure,
		type Server
	} from '#lib/api/panel.js';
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
	import { startupApi } from './api.js';
	import StartupView from './startup-view.svelte';

	let { id }: { id: string } = $props();

	const POLL_MS = 5000;

	const session = getSession();
	const search = getSearch();
	const home = resolve('/(app)');
	// svelte-ignore state_referenced_locally
	const pageHref = livePageHref(id);
	// svelte-ignore state_referenced_locally
	const api = startupApi(id);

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

	// A suspended server grants nothing to anyone but an admin, so it is said rather than hidden.
	const suspended = $derived(Boolean(server?.suspended) && !session.user.is_admin);
	const missing = $derived(
		problem?.code === 'not_found' ||
			problem?.code === 'forbidden' ||
			(server !== undefined && !suspended && !server.permissions.includes('startup.read'))
	);
	const header = $derived(server && consoleServer(server));
	const blocked = $derived.by(() => {
		if (suspended) return 'suspended';
		const state = server?.status.state;
		if (state === 'created' || state === 'installing') return 'installing';
		if (server && openChange(server.id)) return 'changing';
		return state === 'unknown' ? 'offline' : undefined;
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

	async function reinstall(name: string) {
		const result = await reinstallServer(id, name);
		if (result.ok) poller?.now();
		else if (result.code === 'unauthenticated') session.ended();
		return result;
	}
</script>

<svelte:head>
	{#if !missing}
		<title>{server ? `${server.name} · ` : ''}Startup · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={session.user}
		{pageHref}
		current="startup"
		pages={livePages(
			'startup',
			suspended ? undefined : server?.permissions,
			suspended ? undefined : server?.template.capabilities
		)}
		back={{ label: 'All servers', href: home }}
		breadcrumbs={[
			{ label: 'Servers', href: home },
			...(server ? [{ label: server.name, href: pageHref('console') }] : []),
			{ label: 'Startup' }
		]}
		onSignOut={session.signOut}
		onSearch={search.open}
		accountHref={liveAccountHref()}
		title="Startup"
		server={header}
		loading={!server && !problem}
		onPower={power}
		onLeave={leavable ? () => (leaving = true) : undefined}
	>
		{#if server}
			<StartupView
				{api}
				admin={session.user.is_admin}
				canWrite={server.permissions.includes('startup.write')}
				canCommand={server.permissions.includes('startup.command')}
				{blocked}
				onFailure={failed}
				reinstall={header?.canReinstall && !blocked
					? { name: server.name, run: reinstall }
					: undefined}
			/>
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
