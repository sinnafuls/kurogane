<!--
	A server page that needs one permission: the shell with the server's header, and the page
	itself once the server is known. One instance serves one server.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount, type Snippet } from 'svelte';
	import { toast } from 'svelte-sonner';
	import {
		getServer,
		powerServer,
		type Failure,
		type Permission,
		type Server
	} from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { mayLeave } from '#lib/features/members/leave.js';
	import LiveLeave from '#lib/features/members/live-leave.svelte';
	import { getSearch } from '#lib/features/search/search.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import { consoleServer } from './from-api.js';
	import { liveAccountHref, livePageHref, livePages, type ServerPage } from './server-nav.js';
	import ServerShell from './server-shell.svelte';
	import type { PowerAction } from './types.js';

	interface Props {
		id: string;
		page: ServerPage;
		/** Where the name depends on the server, it is asked with the server once that is known. */
		title: string | ((server?: Server) => string);
		/** Without it, or without any of several, there is no such page. */
		permission: Permission | Permission[];
		/** What the server's template must be able to do, any of several, or there is no such page. */
		capability?: string | string[];
		/**
		 * `failed` is told of every refusal of the page's own calls, and `refresh` asks for the
		 * server again after a change to it.
		 */
		children: Snippet<[Server, (failure: Failure) => void, () => void]>;
	}

	let { id, page, title: named, permission, capability, children }: Props = $props();

	const POLL_MS = 5000;

	const session = getSession();
	const search = getSearch();
	const home = resolve('/(app)');
	// svelte-ignore state_referenced_locally
	const pageHref = livePageHref(id);

	let server = $state.raw<Server>();
	let problem = $state.raw<Failure>();
	let poller: Poller | undefined;
	const title = $derived(typeof named === 'string' ? named : named(server));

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

	/** A refusal may mean that the session ended or that the server or permissions changed. */
	function failed(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
		else if (['forbidden', 'conflict', 'node_offline', 'not_found'].includes(failure.code)) {
			poller?.now();
		}
	}

	// A suspended server grants nothing to anyone but an admin, so it is said rather than hidden.
	const suspended = $derived(Boolean(server?.suspended) && !session.user.is_admin);
	const missing = $derived(
		problem?.code === 'not_found' ||
			problem?.code === 'forbidden' ||
			(server !== undefined &&
				!suspended &&
				![permission].flat().some((one) => server?.permissions.includes(one))) ||
			(capability !== undefined &&
				server !== undefined &&
				![capability].flat().some((one) => server?.template.capabilities.includes(one)))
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
		<title>{server ? `${server.name} · ` : ''}{title} · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={session.user}
		{pageHref}
		current={page}
		pages={livePages(
			page,
			suspended ? undefined : server?.permissions,
			suspended ? undefined : server?.template.capabilities
		)}
		back={{ label: 'All servers', href: home }}
		breadcrumbs={[
			{ label: 'Servers', href: home },
			...(server ? [{ label: server.name, href: pageHref('console') }] : []),
			{ label: title }
		]}
		onSignOut={session.signOut}
		onSearch={search.open}
		accountHref={liveAccountHref()}
		{title}
		server={header}
		loading={!server && !problem}
		onPower={power}
		onLeave={leavable ? () => (leaving = true) : undefined}
	>
		{#if server}
			<div class="mx-auto flex w-full max-w-[1240px] flex-col gap-5 p-4 md:px-6 md:py-6">
				{#if suspended}
					<Alert.Root>
						<Alert.Title>This server is suspended</Alert.Title>
						<Alert.Description>
							Nothing can be done with it until an admin lifts that.
						</Alert.Description>
					</Alert.Root>
				{:else}
					{@render children(server, failed, () => poller?.now())}
				{/if}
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
