<!-- The app shell of the pages outside a server, with the main menu. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import ServerIcon from '@lucide/svelte/icons/server';
	import type { Snippet } from 'svelte';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { Breadcrumb, NavGroup } from '#lib/components/app/app-shell.js';
	import { getSearch } from '#lib/features/search/search.js';
	import { getSession } from './session.js';

	interface Props {
		/** The page of the main menu being shown, if it is one of them. */
		current?: 'servers' | 'nodes' | 'templates';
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
	onSearch={search.open}
>
	{@render children()}
</AppShell>
