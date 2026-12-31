<!--
	The app shell of a server page: the server menu, and the server header that stays visible
	on every server page. Phones get the header in place of the top bar.
-->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { AppShellProps, NavItem } from '#lib/components/app/app-shell.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import ServerChange from '#lib/features/changes/server-change.svelte';
	import ServerHeaderMobile from './server-header-mobile.svelte';
	import ServerHeader from './server-header.svelte';
	import { serverNav, serverTabs, type PageHref, type ServerPage } from './server-nav.js';
	import type { ConsoleServer, PowerAction } from './types.js';

	interface Props extends Pick<
		AppShellProps,
		'user' | 'breadcrumbs' | 'onSignOut' | 'onSearch' | 'accountHref'
	> {
		back: { label: string; href: string };
		/** The address of each of the server's pages. */
		pageHref: PageHref;
		/** The page being shown. */
		current: ServerPage;
		/** The pages that exist. Left out, the menu shows all of them. */
		pages?: ServerPage[];
		/** The pages that extensions add, after the panel's own. */
		extensions?: NavItem[];
		/** The page's name, such as "Console". It is the heading when there is no server. */
		title: string;
		/** Left out while the server is loading or could not be loaded. */
		server?: ConsoleServer;
		loading?: boolean;
		onPower: (action: PowerAction) => void;
		/** Adds "Download log" to the phone menu. */
		onDownload?: () => void;
		/** Adds "Reinstall" to the menu of a server that can be reinstalled. */
		onReinstall?: () => void;
		/** Adds "Leave server" to the menu, for a member who is not the owner. */
		onLeave?: () => void;
		/** Leaves out the phone header, for something that needs the whole screen. */
		bare?: boolean;
		children: Snippet;
	}

	let {
		user,
		breadcrumbs,
		onSignOut,
		onSearch,
		accountHref,
		back,
		pageHref,
		current,
		pages,
		extensions,
		title,
		server,
		loading = false,
		onPower,
		onDownload,
		onReinstall,
		onLeave,
		bare = false,
		children
	}: Props = $props();

	// Software is there for Minecraft servers, which `pages` does not know.
	const shownPages = $derived<ServerPage[] | undefined>(
		pages && (server?.software || current === 'software') ? [...pages, 'software'] : pages
	);
	const nav = $derived(serverNav(pageHref, current, shownPages, extensions));
	const tabs = $derived(serverTabs(pageHref, current, shownPages, extensions));
</script>

<AppShell
	{user}
	navLabel="Server"
	{nav}
	{back}
	{breadcrumbs}
	{onSignOut}
	{onSearch}
	{accountHref}
	width="full"
>
	{#snippet mobileHeader()}
		{#if !bare}
			<ServerHeaderMobile
				{server}
				{title}
				{loading}
				{back}
				{tabs}
				{onPower}
				{onDownload}
				{onReinstall}
				{onSearch}
				{onLeave}
			/>
		{/if}
	{/snippet}

	{#if server}
		<ServerHeader {server} {onPower} {onReinstall} {onLeave} />
	{:else if loading}
		<div class="hidden items-center justify-between gap-4 border-b border-border px-6 py-4 md:flex">
			<div class="flex items-center gap-3.5" aria-hidden="true">
				<Skeleton class="size-11 rounded-lg" />
				<!-- The same rows as the header, so nothing moves when the server arrives. -->
				<div class="flex flex-col gap-[3px]">
					<div class="flex h-6 items-center"><Skeleton class="h-5 w-44" /></div>
					<div class="flex h-6 items-center"><Skeleton class="h-3.5 w-72" /></div>
				</div>
			</div>
			<div class="flex gap-2" aria-hidden="true">
				<Skeleton class="h-(--control-height) w-22" />
				<Skeleton class="h-(--control-height) w-19" />
			</div>
			<h1 class="sr-only">{title}</h1>
		</div>
	{:else}
		<h1 class="sr-only max-md:hidden">{title}</h1>
	{/if}

	{#if server?.changes}
		{#key server.id}
			<ServerChange
				serverId={server.id}
				{...server.changes}
				listen={current !== 'console'}
				hidden={bare}
				done={current === 'extension'}
			/>
		{/key}
	{/if}

	{@render children()}
</AppShell>
