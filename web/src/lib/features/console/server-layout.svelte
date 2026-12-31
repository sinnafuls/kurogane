<!--
	The layout of a server's pages: the shell with the menu and the server's header, which stay
	while one page gives way to another. One instance serves one server.
-->
<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { afterNavigate } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onMount, type Snippet } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import { toast } from 'svelte-sonner';
	import type { Permission, Server } from '#lib/api/panel.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { mayLeave } from '#lib/features/members/leave.js';
	import LiveLeave from '#lib/features/members/live-leave.svelte';
	import { getSearch } from '#lib/features/search/search.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { consoleServer } from './from-api.js';
	import { ServerContext, setServerContext } from './server-context.svelte.js';
	import {
		extensionItems,
		liveAccountHref,
		livePageHref,
		livePages,
		type ServerPage
	} from './server-nav.js';
	import ServerShell from './server-shell.svelte';
	import type { PowerAction } from './types.js';

	let { id, children }: { id: string; children: Snippet } = $props();

	interface Route {
		page: ServerPage;
		/** Where the name depends on the server, it is asked with the server once that is known. */
		title: string | ((server?: Server) => string);
		/** Without it, or without any of several, there is no such page. */
		permission?: Permission | Permission[];
		/** What the server's template must be able to do, any of several, or there is no such page. */
		capability?: string | string[];
		/**
		 * On a suspended server, which grants nothing to anyone but an admin: `notice` says so in
		 * place of the page, `page` leaves the page to say it. Left out, the permission is needed.
		 */
		suspended?: 'notice' | 'page';
		/** The page brings no column of its own. */
		framed?: boolean;
	}

	/** A page in the column of the server pages, which says for it that a server is suspended. */
	const plain = (
		name: ServerPage,
		title: Route['title'],
		permission: Route['permission'],
		capability?: Route['capability']
	): Route => ({
		page: name,
		title,
		permission,
		capability,
		suspended: 'notice',
		framed: true
	});

	const routes: Record<string, Route> = {
		'': { page: 'console', title: 'Console' },
		'/activity': {
			page: 'activity',
			title: 'Activity',
			permission: 'activity.read',
			suspended: 'page',
			framed: true
		},
		'/backups': plain('backups', 'Backups', 'backups.read'),
		'/config': plain('config', 'Config', 'files.read'),
		'/crashes': plain('crashes', 'Crashes', 'files.read', 'minecraft-java'),
		'/databases': plain('databases', 'Databases', 'databases.read'),
		// Who has it, the panel says: it lists only the tabs the viewer may open.
		'/extensions/[extension]': plain('extension', 'Extension', undefined),
		'/files': { page: 'files', title: 'Files', permission: 'files.read' },
		'/logs': plain('logs', 'Logs', 'files.read'),
		'/members': {
			page: 'members',
			title: 'Members',
			permission: 'members.manage',
			suspended: 'page',
			framed: true
		},
		// A part of Mods or Plugins, so the menu marks that.
		'/modpacks': plain('mods', 'Modpacks', 'files.read', 'minecraft-java'),
		'/mods': plain(
			'mods',
			(server) =>
				server?.template.capabilities.some((one) => ['plugins', 'rust'].includes(one))
					? 'Plugins'
					: 'Mods',
			'files.read',
			['mods', 'plugins', 'palworld', 'rust', 'minecraft-java']
		),
		'/network': plain('network', 'Network', 'network.read'),
		'/players': plain('players', 'Players', 'files.read', 'minecraft-java'),
		'/schedules': plain('schedules', 'Schedules', 'schedules.read'),
		'/settings': plain('settings', 'Settings', [
			'server.rename',
			'server.reinstall',
			'server.delete',
			'network.write',
			'backups.restore'
		]),
		'/sftp': { page: 'sftp', title: 'SFTP', permission: 'files.sftp', suspended: 'page' },
		'/software': plain('software', 'Software', 'startup.read'),
		'/startup': {
			page: 'startup',
			title: 'Startup',
			permission: 'startup.read',
			suspended: 'page'
		},
		'/usage': plain('usage', 'Usage', 'console.read'),
		'/worlds': plain('worlds', 'Worlds', 'files.read', 'minecraft-java')
	};

	const session = getSession();
	const search = getSearch();
	const phone = new MediaQuery('(max-width: 767.98px)');
	const home = resolve('/(app)');
	// svelte-ignore state_referenced_locally
	const pageHref = livePageHref(id);

	// svelte-ignore state_referenced_locally
	const context = new ServerContext(id, session.ended);
	setServerContext(context);
	onMount(() => context.start());

	// Another page of the server looks at it again, so that it starts from what is true now.
	afterNavigate(({ from, to }) => {
		if (from?.params?.id !== id || from.url.pathname === to?.url.pathname) return;
		leaving = false;
		context.refresh();
		void context.loadExtensions();
	});

	// Kept before the screen changes: the not-found page drops the console page, and with it
	// what had found that out.
	$effect.pre(() => {
		if (context.console?.live.phase === 'missing') context.gone();
	});

	const route = $derived(
		routes[page.route.id?.replace('/(app)/servers/[id]', '') ?? ''] ?? routes['']
	);
	const server = $derived(context.server);
	const problem = $derived(context.problem);
	const attached = $derived(context.console);
	const extension = $derived(route.page === 'extension' ? page.params.extension : undefined);
	const tab = $derived(extension ? context.tab(extension) : undefined);
	// The console loads by itself; every other page needs the server first.
	const isConsole = $derived(route.page === 'console');
	const title = $derived(
		tab?.title
			? visibleText(tab.title)
			: typeof route.title === 'string'
				? route.title
				: route.title(server)
	);
	const suspended = $derived(Boolean(server?.suspended) && !session.user.is_admin);

	const missing = $derived.by(() => {
		if (isConsole) return attached?.live.phase === 'missing' || problem?.code === 'not_found';
		if (problem?.code === 'not_found' || problem?.code === 'forbidden') return true;
		if (!server) return false;
		const granted =
			route.permission === undefined ||
			(suspended && route.suspended !== undefined) ||
			[route.permission].flat().some((one) => server.permissions.includes(one));
		const able =
			route.capability === undefined ||
			[route.capability].flat().some((one) => server.template.capabilities.includes(one));
		// A suspended server says so in place of an extension's page, whether it is listed or not.
		if (extension && !stripped && context.extensions && !tab) return true;
		return !granted || !able;
	});

	const header = $derived(server && consoleServer(server, attached?.live.job));
	const loading = $derived(
		!server && (attached ? attached.live.phase === 'loading' : !problem || isConsole)
	);
	const stripped = $derived(suspended && route.suspended !== undefined);

	const extensionTabs = $derived(
		extensionItems(
			id,
			stripped
				? []
				: (context.extensions?.items ?? [])
						.filter((slot) => slot.slot === 'server.tab')
						// One page for each extension, whatever its manifest says.
						.filter((slot) => context.tab(slot.extension) === slot)
						.map((slot) => ({
							extension: slot.extension,
							title: visibleText(slot.title ?? slot.name)
						})),
			extension
		)
	);

	// A member may leave from the server menu of any of its pages.
	let leaving = $state(false);
	const leavable = $derived(mayLeave(session.user, server));

	async function power(action: PowerAction) {
		if (attached) return attached.power(action);
		const refused = await context.power(action);
		if (refused) toast.error(`Could not ${action} ${server?.name ?? 'the server'}. ${refused}`);
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle(server?.name, title)}</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<ServerShell
		user={session.user}
		{pageHref}
		current={route.page}
		pages={livePages(
			route.page,
			stripped ? undefined : server?.permissions,
			stripped ? undefined : server?.template.capabilities
		)}
		extensions={extensionTabs}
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
		{loading}
		onPower={power}
		onLeave={leavable ? () => (leaving = true) : undefined}
		onDownload={attached?.download}
		onReinstall={attached?.reinstall}
		bare={route.page === 'files' && phone.current && page.url.searchParams.has('file')}
	>
		<!-- The console loads by itself, and says itself when it cannot. -->
		{#if isConsole}
			{@render children()}
		{:else if server}
			{#if route.framed}
				<div class="mx-auto flex w-full max-w-[1240px] flex-col gap-5 p-4 md:px-6 md:py-6">
					{#if suspended && route.suspended === 'notice'}
						<Alert.Root>
							<Alert.Title>This server is suspended</Alert.Title>
							<Alert.Description>
								Nothing can be done with it until an admin lifts that.
							</Alert.Description>
						</Alert.Root>
					{:else}
						{@render children()}
					{/if}
				</div>
			{:else}
				{@render children()}
			{/if}
		{:else if problem}
			<Empty.Root role="alert">
				<Empty.Header>
					<Empty.Title><h2>Could not load the server</h2></Empty.Title>
					<Empty.Description>{problem.message}</Empty.Description>
				</Empty.Header>
				<Empty.Content>
					<Button variant="secondary" onclick={context.refresh}>Retry</Button>
				</Empty.Content>
			</Empty.Root>
		{/if}
	</ServerShell>

	{#if leavable && server}
		<LiveLeave bind:open={leaving} {id} name={server.name} />
	{/if}
{/if}
