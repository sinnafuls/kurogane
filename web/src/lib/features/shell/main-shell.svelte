<!-- The app shell of the pages outside a server, with the main menu. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import ArrowRightLeftIcon from '@lucide/svelte/icons/arrow-right-left';
	import BellIcon from '@lucide/svelte/icons/bell';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import DatabaseIcon from '@lucide/svelte/icons/database';
	import FolderSymlinkIcon from '@lucide/svelte/icons/folder-symlink';
	import HardDriveIcon from '@lucide/svelte/icons/hard-drive';
	import LayoutDashboardIcon from '@lucide/svelte/icons/layout-dashboard';
	import MailIcon from '@lucide/svelte/icons/mail';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import PlugIcon from '@lucide/svelte/icons/plug';
	import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
	import ServerIcon from '@lucide/svelte/icons/server';
	import UsersIcon from '@lucide/svelte/icons/users';
	import type { Snippet } from 'svelte';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { Breadcrumb, NavGroup } from '#lib/components/app/app-shell.js';
	import { getSearch } from '#lib/features/search/search.js';
	import { getSession } from './session.js';

	interface Props {
		/** The page of the main menu being shown, if it is one of them. */
		current?:
			| 'servers'
			| 'overview'
			| 'nodes'
			| 'templates'
			| 'storage'
			| 'hosts'
			| 'mounts'
			| 'integrations'
			| 'notifications'
			| 'users'
			| 'email'
			| 'migrations'
			| 'audit';
		breadcrumbs: Breadcrumb[];
		children: Snippet;
	}

	let { current, breadcrumbs, children }: Props = $props();

	const session = getSession();
	// The search box and Ctrl K open the command palette on every page.
	const search = getSearch();

	const nav = $derived<NavGroup[]>([
		{
			items: [
				{
					label: 'Servers',
					href: resolve('/(app)'),
					icon: ServerIcon,
					current: current === 'servers'
				}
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
								label: 'Users',
								href: resolve('/(app)/admin/users'),
								icon: UsersIcon,
								current: current === 'users'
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
