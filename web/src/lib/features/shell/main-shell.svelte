<!-- The app shell of the pages outside a server, with the main menu. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import ServerIcon from '@lucide/svelte/icons/server';
	import type { Snippet } from 'svelte';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { Breadcrumb, NavGroup } from '#lib/components/app/app-shell.js';
	import { getSession } from './session.js';

	interface Props {
		/** The page of the main menu being shown, if it is one of them. */
		current?: 'servers';
		breadcrumbs: Breadcrumb[];
		/** The search box is shown only when this is given. */
		onSearch?: () => void;
		children: Snippet;
	}

	let { current, breadcrumbs, onSearch, children }: Props = $props();

	const session = getSession();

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
		}
	]);
</script>

<AppShell
	user={session.user}
	navLabel="Main"
	{nav}
	{breadcrumbs}
	onSignOut={session.signOut}
	{onSearch}
>
	{@render children()}
</AppShell>
