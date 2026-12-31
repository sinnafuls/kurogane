<!--
	The command palette: the servers the viewer can see, each leading to its console, and the
	pages the viewer may open. It asks the panel for the servers every time it opens. There
	are no other commands in it.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page as route } from '$app/state';
	import ArrowRightLeftIcon from '@lucide/svelte/icons/arrow-right-left';
	import BellIcon from '@lucide/svelte/icons/bell';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import DatabaseIcon from '@lucide/svelte/icons/database';
	import FolderSymlinkIcon from '@lucide/svelte/icons/folder-symlink';
	import HardDriveIcon from '@lucide/svelte/icons/hard-drive';
	import InfoIcon from '@lucide/svelte/icons/info';
	import LayoutDashboardIcon from '@lucide/svelte/icons/layout-dashboard';
	import MailIcon from '@lucide/svelte/icons/mail';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import PackageIcon from '@lucide/svelte/icons/package';
	import PaletteIcon from '@lucide/svelte/icons/palette';
	import PlugIcon from '@lucide/svelte/icons/plug';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import PuzzleIcon from '@lucide/svelte/icons/puzzle';
	import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
	import ServerIcon from '@lucide/svelte/icons/server';
	import UsersIcon from '@lucide/svelte/icons/users';
	import WaypointsIcon from '@lucide/svelte/icons/waypoints';
	import { untrack } from 'svelte';
	import { listServers, type Server } from '#lib/api/panel.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Command from '#lib/components/ui/command/index.js';
	import { livePageHref, livePages, serverNav } from '#lib/features/console/server-nav.js';
	import { Kbd } from '#lib/components/ui/kbd/index.js';

	interface Props {
		open: boolean;
		/** Admins also get the pages only they have. */
		admin: boolean;
		onSessionEnded: () => void;
	}

	let { open = $bindable(false), admin, onSessionEnded }: Props = $props();

	const pages = $derived([
		{ value: 'page:servers', label: 'Servers', href: resolve('/(app)'), icon: ServerIcon },
		{
			value: 'page:private-networks',
			label: 'Private networks',
			href: resolve('/(app)/private-networks'),
			icon: WaypointsIcon
		},
		// Only admins have these pages; for anyone else the panel answers that they do not exist.
		...(admin
			? [
					{
						value: 'page:overview',
						label: 'Overview',
						href: resolve('/(app)/admin/overview'),
						icon: LayoutDashboardIcon
					},
					{
						value: 'page:nodes',
						label: 'Nodes',
						href: resolve('/(app)/admin/nodes'),
						icon: NetworkIcon
					},
					{
						value: 'page:templates',
						label: 'Templates',
						href: resolve('/(app)/admin/templates'),
						icon: BoxesIcon
					},
					{
						value: 'page:catalogue',
						label: 'Template catalogue',
						href: resolve('/(app)/admin/templates/catalogue'),
						icon: BoxesIcon
					},
					{
						value: 'page:backup-storage',
						label: 'Backup storage',
						href: resolve('/(app)/admin/backup-storage'),
						icon: HardDriveIcon
					},
					{
						value: 'page:database-hosts',
						label: 'Database hosts',
						href: resolve('/(app)/admin/database-hosts'),
						icon: DatabaseIcon
					},
					{
						value: 'page:mounts',
						label: 'Mounts',
						href: resolve('/(app)/admin/mounts'),
						icon: FolderSymlinkIcon
					},
					{
						value: 'page:integrations',
						label: 'Integrations',
						href: resolve('/(app)/admin/integrations'),
						icon: PlugIcon
					},
					{
						value: 'page:extensions',
						label: 'Extensions',
						href: resolve('/(app)/admin/extensions'),
						icon: PuzzleIcon
					},
					{
						value: 'page:users',
						label: 'Users',
						href: resolve('/(app)/admin/users'),
						icon: UsersIcon
					},
					{
						value: 'page:branding',
						label: 'Branding',
						href: resolve('/(app)/admin/branding'),
						icon: PaletteIcon
					},
					{
						value: 'page:email',
						label: 'Email',
						href: resolve('/(app)/admin/email'),
						icon: MailIcon
					},
					{
						value: 'page:notifications',
						label: 'Notifications',
						href: resolve('/(app)/admin/notifications'),
						icon: BellIcon
					},
					{
						value: 'page:migrations',
						label: 'Migration',
						href: resolve('/(app)/admin/migrations'),
						icon: ArrowRightLeftIcon
					},
					{
						value: 'page:audit-log',
						label: 'Audit log',
						href: resolve('/(app)/admin/audit-log'),
						icon: ScrollTextIcon
					},
					{
						value: 'page:new-server',
						label: 'New server',
						href: resolve('/(app)/servers/new'),
						icon: PlusIcon
					}
				]
			: []),
		{ value: 'page:about', label: 'About', href: resolve('/(app)/about'), icon: InfoIcon }
	]);

	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let servers = $state.raw<Server[]>([]);
	let query = $state('');
	/** The item the arrow keys are on. */
	let value = $state('');
	let field = $state<HTMLInputElement | null>(null);

	// On a server's page, the other pages of that server.
	const here = $derived(servers.find((server) => server.id === route.params.id));
	const herePages = $derived(
		here
			? [
					...serverNav(livePageHref(here.id), 'console', [
						...livePages('console', here.permissions, here.template.capabilities),
						...(here.template.capabilities.includes('minecraft-java') &&
						here.permissions.includes('startup.read')
							? ['software' as const]
							: [])
					]).flatMap((group) => group.items),
					...(here.template.capabilities.includes('minecraft-java') &&
					here.permissions.includes('files.read')
						? [
								{
									label: 'Modpacks',
									href: resolve('/(app)/servers/[id]/modpacks', { id: here.id }),
									icon: PackageIcon
								}
							]
						: [])
				]
			: []
	);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		const result = await listServers(own.signal);
		if (own.signal.aborted) return;
		if (!result.ok) {
			servers = [];
			status = 'error';
			if (result.code === 'unauthenticated') onSessionEnded();
			return;
		}
		servers = [...result.data.items].sort((a, b) => a.name.localeCompare(b.name));
		status = 'ready';
		// The servers arrive above the pages. Before anything is typed, the first one is chosen.
		if (!query && servers.length > 0) value = `server:${servers[0].id}`;
	}

	// The servers are asked for when the palette opens. What an earlier opening got stays
	// on screen until the new answer is there.
	$effect(() => {
		if (!open) return;
		untrack(() => {
			query = '';
			value = '';
			void load();
		});
		return () => request?.abort();
	});

	/** Retry is gone once the request is on its way, so the cursor goes back to the field. */
	function retry() {
		field?.focus();
		void load();
	}

	// An item's value only has to be its own; what is searched are its keywords, so a server
	// that has a page's name stays a separate item. Every word typed has to be part of one of
	// them, as in the list's own filter: letters scattered over a name do not count, so a
	// full address finds one server and not its neighbours too.
	function score(_value: string, search: string, keywords: string[] = []): number {
		const texts = keywords.map((keyword) => keyword.toLowerCase());
		const words = search.toLowerCase().split(' ').filter(Boolean);
		if (!words.every((word) => texts.some((text) => text.includes(word)))) return 0;
		// The first keyword is the name. A name that starts with what was typed comes first.
		const name = texts[0] ?? '';
		const typed = words.join(' ');
		if (name.startsWith(typed)) return 1;
		return name.includes(typed) ? 0.8 : 0.5;
	}

	const note = 'px-4.5 pt-3 pb-1 text-[13px] text-text-secondary';
</script>

<Command.Dialog
	bind:open
	bind:value
	title="Search"
	description="Go to a server or a page."
	label="Search servers and pages"
	filter={score}
>
	<Command.Input bind:ref={field} bind:value={query} placeholder="Search servers and pages" />

	{#if status === 'error'}
		<div role="alert" class="flex items-center justify-between gap-3 px-4.5 pt-3 pb-1 text-[13px]">
			<span>The servers could not be loaded. Check your connection and try again.</span>
			<Button variant="secondary" size="sm" onclick={retry}>Retry</Button>
		</div>
	{:else if servers.length === 0}
		<p role="status" class={note}>
			{#if status === 'loading'}
				Loading servers
			{:else if admin}
				No server has been created on this panel yet.
			{:else}
				You have access to no servers yet.
			{/if}
		</p>
	{/if}

	<Command.List>
		{#if servers.length > 0}
			<Command.Group heading="Servers">
				{#each servers as server (server.id)}
					<Command.LinkItem
						value="server:{server.id}"
						keywords={[server.name, server.address, server.node.name, server.template.name]}
						href={resolve('/(app)/servers/[id]', { id: server.id })}
						onSelect={() => (open = false)}
					>
						<span
							aria-hidden="true"
							class="flex size-6 flex-none items-center justify-center rounded-md border border-border-strong bg-surface font-mono text-[10px] font-semibold"
						>
							{server.template.symbol}
						</span>
						<span class="min-w-0 flex-1 truncate">{server.name}</span>
						<Command.Shortcut class="flex-none font-mono">
							<span data-private>{server.address}</span>
						</Command.Shortcut>
					</Command.LinkItem>
				{/each}
			</Command.Group>
		{/if}
		{#if here}
			<Command.Group heading="This server">
				{#each herePages as item (item.label)}
					<Command.LinkItem
						value="here:{item.label}"
						keywords={[item.label]}
						href={item.href}
						onSelect={() => (open = false)}
					>
						<item.icon class="text-text-secondary" aria-hidden="true" />
						{item.label}
					</Command.LinkItem>
				{/each}
			</Command.Group>
		{/if}
		<Command.Group heading="Go to">
			{#each pages as page (page.value)}
				<Command.LinkItem
					value={page.value}
					keywords={[page.label]}
					href={page.href}
					onSelect={() => (open = false)}
				>
					<page.icon class="text-text-secondary" aria-hidden="true" />
					{page.label}
				</Command.LinkItem>
			{/each}
		</Command.Group>
	</Command.List>
	<Command.Empty>Nothing matches. Try a server's name or address, or a page.</Command.Empty>

	<!-- For keyboards; a touch screen has none of these keys. -->
	<div
		class="flex gap-4 border-t border-border-strong px-4 py-2.5 text-xs text-text-secondary pointer-coarse:hidden"
	>
		<span class="flex items-center gap-1.5"><Kbd>↑↓</Kbd> to move</span>
		<span class="flex items-center gap-1.5"><Kbd>Enter</Kbd> to open</span>
		<span class="flex items-center gap-1.5"><Kbd>Esc</Kbd> to close</span>
	</div>
</Command.Dialog>
