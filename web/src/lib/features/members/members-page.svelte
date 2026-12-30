<!--
	A server's Members page, fed by the panel. One instance serves one server.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { memberInvitesApi, membersApi, watching } from '#lib/api/accounts.js';
	import { getServer, powerServer, type Failure, type Server } from '#lib/api/panel.js';
	import { canSendEmail } from '#lib/auth/session.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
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
	import MembersView from './members-view.svelte';

	let { id }: { id: string } = $props();

	const POLL_MS = 5000;

	const session = getSession();
	const search = getSearch();
	const home = resolve('/(app)');
	// svelte-ignore state_referenced_locally
	const pageHref = livePageHref(id);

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

	let email = $state(false);

	onMount(() => {
		void canSendEmail().then((can) => (email = can));
		void load();
		poller = pollWhileVisible(load, POLL_MS);
		return () => poller?.stop();
	});

	/** A refusal may mean that the session ended or that the viewer's permissions changed. */
	function failed(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
		else if (failure.code === 'forbidden') poller?.now();
	}

	// svelte-ignore state_referenced_locally
	const api = watching(membersApi(id), failed);

	// svelte-ignore state_referenced_locally
	const invites = watching(memberInvitesApi(id), failed);

	// A suspended server grants nothing to anyone but an admin, so it is said rather than hidden.
	const suspended = $derived(Boolean(server?.suspended) && !session.user.is_admin);
	const missing = $derived(
		problem?.code === 'not_found' ||
			problem?.code === 'forbidden' ||
			(server !== undefined && !suspended && !server.permissions.includes('members.manage'))
	);
	const header = $derived(server && consoleServer(server));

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
		<title>{server ? `${server.name} · ` : ''}Members · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={session.user}
		{pageHref}
		current="members"
		pages={livePages(
			'members',
			suspended ? undefined : server?.permissions,
			suspended ? undefined : server?.template.capabilities
		)}
		back={{ label: 'All servers', href: home }}
		breadcrumbs={[
			{ label: 'Servers', href: home },
			...(server ? [{ label: server.name, href: pageHref('console') }] : []),
			{ label: 'Members' }
		]}
		onSignOut={session.signOut}
		onSearch={search.open}
		accountHref={liveAccountHref()}
		title="Members"
		server={header}
		loading={!server && !problem}
		onPower={power}
		onLeave={leavable ? () => (leaving = true) : undefined}
	>
		{#if server}
			<div class="mx-auto flex w-full max-w-[1240px] flex-col gap-5 p-4 md:px-6 md:py-6">
				<MembersView
					{api}
					viewer={session.user}
					invites={email ? invites : undefined}
					onLeft={() => void goto(home)}
				/>
			</div>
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
