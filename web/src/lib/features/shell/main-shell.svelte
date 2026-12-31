<!--
	The app shell of the pages outside a server, with the main menu. The layout keeps it while
	one of those pages gives way to another.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import ArrowRightLeftIcon from '@lucide/svelte/icons/arrow-right-left';
	import BellIcon from '@lucide/svelte/icons/bell';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import DatabaseIcon from '@lucide/svelte/icons/database';
	import FolderSymlinkIcon from '@lucide/svelte/icons/folder-symlink';
	import HardDriveIcon from '@lucide/svelte/icons/hard-drive';
	import LayoutDashboardIcon from '@lucide/svelte/icons/layout-dashboard';
	import MailIcon from '@lucide/svelte/icons/mail';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import PaletteIcon from '@lucide/svelte/icons/palette';
	import PlugIcon from '@lucide/svelte/icons/plug';
	import PuzzleIcon from '@lucide/svelte/icons/puzzle';
	import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
	import ServerIcon from '@lucide/svelte/icons/server';
	import UsersIcon from '@lucide/svelte/icons/users';
	import WaypointsIcon from '@lucide/svelte/icons/waypoints';
	import { onMount, type Snippet } from 'svelte';
	import { extensionsApi, type ExtensionSlot } from '#lib/api/extensions.js';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { Breadcrumb, NavGroup } from '#lib/components/app/app-shell.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { getSearch } from '#lib/features/search/search.js';
	import ErrorPage from './error-page.svelte';
	import { setNotFound } from './not-found.js';
	import { getSession } from './session.js';

	let { children }: { children: Snippet } = $props();

	type Current =
		| 'servers'
		| 'private-networks'
		| 'overview'
		| 'nodes'
		| 'templates'
		| 'storage'
		| 'hosts'
		| 'mounts'
		| 'branding'
		| 'integrations'
		| 'extensions'
		| 'notifications'
		| 'users'
		| 'email'
		| 'migrations'
		| 'audit'
		| 'extension-page';

	const admin = { label: 'Admin' };
	const templates = { label: 'Templates', href: resolve('/(app)/admin/templates') };
	const nodes = { label: 'Nodes', href: resolve('/(app)/admin/nodes') };
	const extensions = { label: 'Extensions', href: resolve('/(app)/admin/extensions') };
	const account = { label: 'Account', href: resolve('/(app)/account') };

	/** What the menu marks and the breadcrumbs say, by the route of the page. */
	const routes: Record<string, [Current | undefined, ...Breadcrumb[]]> = {
		'/(app)': ['servers', { label: 'Servers' }],
		'/(app)/servers/new': [
			'servers',
			{ label: 'Servers', href: resolve('/(app)') },
			{ label: 'New server' }
		],
		'/(app)/about': [undefined, { label: 'About' }],
		'/(app)/private-networks': ['private-networks', { label: 'Private networks' }],
		'/(app)/extensions/[extension]': ['extension-page', { label: 'Page' }],
		'/(app)/account': [undefined, { label: 'Account' }],
		'/(app)/account/activity': [undefined, account, { label: 'Your activity' }],
		'/(app)/admin/overview': ['overview', admin, { label: 'Overview' }],
		'/(app)/admin/nodes': ['nodes', admin, { label: 'Nodes' }],
		'/(app)/admin/nodes/new': ['nodes', admin, nodes, { label: 'Add node' }],
		'/(app)/admin/nodes/[id]': ['nodes', admin, nodes, { label: 'Edit node' }],
		'/(app)/admin/templates': ['templates', admin, { label: 'Templates' }],
		'/(app)/admin/templates/catalogue': ['templates', admin, templates, { label: 'Catalogue' }],
		'/(app)/admin/templates/import': ['templates', templates, { label: 'Import egg' }],
		'/(app)/admin/templates/new': ['templates', templates, { label: 'New template' }],
		'/(app)/admin/templates/[id]': ['templates', templates, { label: 'Edit template' }],
		'/(app)/admin/backup-storage': ['storage', admin, { label: 'Backup storage' }],
		'/(app)/admin/database-hosts': ['hosts', admin, { label: 'Database hosts' }],
		'/(app)/admin/mounts': ['mounts', admin, { label: 'Mounts' }],
		'/(app)/admin/branding': ['branding', admin, { label: 'Branding' }],
		'/(app)/admin/integrations': ['integrations', admin, { label: 'Integrations' }],
		'/(app)/admin/extensions': ['extensions', admin, { label: 'Extensions' }],
		'/(app)/admin/extensions/[extension]': ['extensions', admin, extensions, { label: 'Page' }],
		'/(app)/admin/users': ['users', admin, { label: 'Users' }],
		'/(app)/admin/email': ['email', admin, { label: 'Email' }],
		'/(app)/admin/notifications': ['notifications', admin, { label: 'Notifications' }],
		'/(app)/admin/migrations': ['migrations', admin, { label: 'Migration' }],
		'/(app)/admin/audit-log': ['audit', admin, { label: 'Audit log' }]
	};

	const route = $derived(routes[page.route.id ?? ''] ?? [undefined]);
	const current = $derived(route[0]);

	// The address of a page that said it does not exist. Every visit has its own, so one that
	// is visited again asks again.
	let gone = $state.raw<typeof page.url>();
	setNotFound(() => (gone = page.url));

	const session = getSession();
	// The search box and Ctrl K open the command palette on every page.
	const search = getSearch();

	// The pages that extensions have for whoever is signed in.
	let pages = $state.raw<ExtensionSlot[]>([]);
	onMount(() => {
		const request = new AbortController();
		void extensionsApi.ofPerson(request.signal).then((result) => {
			if (!request.signal.aborted && result.ok) pages = result.data.items;
		});
		return () => request.abort();
	});

	// The page of an extension is named by the extension.
	const breadcrumbs = $derived.by<Breadcrumb[]>(() => {
		const own = pages.find((one) => one.extension === page.params.extension);
		return current === 'extension-page' && own
			? [{ label: visibleText(own.title ?? own.name) }]
			: (route.slice(1) as Breadcrumb[]);
	});

	const nav = $derived<NavGroup[]>([
		{
			items: [
				{
					label: 'Servers',
					href: resolve('/(app)'),
					icon: ServerIcon,
					current: current === 'servers'
				},
				{
					label: 'Private networks',
					href: resolve('/(app)/private-networks'),
					icon: WaypointsIcon,
					current: current === 'private-networks'
				},
				...pages.map((one) => ({
					label: visibleText(one.title ?? one.name),
					href: resolve('/(app)/extensions/[extension]', { extension: one.extension }),
					icon: PuzzleIcon,
					current: current === 'extension-page' && page.params.extension === one.extension
				}))
			]
		},
		// Only admins have these pages; for anyone else the panel answers that they do not exist.
		...(session.user.is_admin
			? [
					{
						label: 'Admin',
						items: [
							{
								label: 'Overview',
								href: resolve('/(app)/admin/overview'),
								icon: LayoutDashboardIcon,
								current: current === 'overview'
							},
							{
								label: 'Nodes',
								href: resolve('/(app)/admin/nodes'),
								icon: NetworkIcon,
								current: current === 'nodes'
							},
							{
								label: 'Templates',
								href: resolve('/(app)/admin/templates'),
								icon: BoxesIcon,
								current: current === 'templates'
							},
							{
								label: 'Backup storage',
								href: resolve('/(app)/admin/backup-storage'),
								icon: HardDriveIcon,
								current: current === 'storage'
							},
							{
								label: 'Database hosts',
								href: resolve('/(app)/admin/database-hosts'),
								icon: DatabaseIcon,
								current: current === 'hosts'
							},
							{
								label: 'Mounts',
								href: resolve('/(app)/admin/mounts'),
								icon: FolderSymlinkIcon,
								current: current === 'mounts'
							},
							{
								label: 'Integrations',
								href: resolve('/(app)/admin/integrations'),
								icon: PlugIcon,
								current: current === 'integrations'
							},
							{
								label: 'Extensions',
								href: resolve('/(app)/admin/extensions'),
								icon: PuzzleIcon,
								current: current === 'extensions'
							},
							{
								label: 'Users',
								href: resolve('/(app)/admin/users'),
								icon: UsersIcon,
								current: current === 'users'
							},
							{
								label: 'Branding',
								href: resolve('/(app)/admin/branding'),
								icon: PaletteIcon,
								current: current === 'branding'
							},
							{
								label: 'Email',
								href: resolve('/(app)/admin/email'),
								icon: MailIcon,
								current: current === 'email'
							},
							{
								label: 'Notifications',
								href: resolve('/(app)/admin/notifications'),
								icon: BellIcon,
								current: current === 'notifications'
							},
							{
								label: 'Migration',
								href: resolve('/(app)/admin/migrations'),
								icon: ArrowRightLeftIcon,
								current: current === 'migrations'
							},
							{
								label: 'Audit log',
								href: resolve('/(app)/admin/audit-log'),
								icon: ScrollTextIcon,
								current: current === 'audit'
							}
						]
					}
				]
			: [])
	]);
</script>

{#if gone === page.url}
	<ErrorPage status={404} />
{:else}
	<AppShell
		user={session.user}
		navLabel="Main"
		{nav}
		{breadcrumbs}
		onSignOut={session.signOut}
		accountHref={resolve('/(app)/account')}
		onSearch={search.open}
	>
		{@render children()}
	</AppShell>
{/if}
