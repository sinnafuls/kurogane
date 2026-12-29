<!-- The shell of the account, users and audit log previews. Loaded only under `vite dev`. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
	import ServerIcon from '@lucide/svelte/icons/server';
	import UsersIcon from '@lucide/svelte/icons/users';
	import type { Snippet } from 'svelte';
	import { toast } from 'svelte-sonner';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { Breadcrumb, NavGroup } from '#lib/components/app/app-shell.js';
	import PreviewStates from './preview-states.svelte';

	interface Props {
		current?: 'users' | 'audit';
		breadcrumbs: Breadcrumb[];
		variants: { state: string | null; label: string }[];
		user: { username: string; is_admin: boolean };
		children: Snippet;
	}

	let { current, breadcrumbs, variants, user, children }: Props = $props();

	const templates = resolve('/(dev)/preview/templates');

	const nav = $derived<NavGroup[]>([
		{ items: [{ label: 'Servers', href: resolve('/(dev)/preview/servers'), icon: ServerIcon }] },
		...(user.is_admin
			? [
					{
						label: 'Admin',
						items: [
							{ label: 'Nodes', href: `${templates}#nodes`, icon: NetworkIcon },
							{ label: 'Templates', href: templates, icon: BoxesIcon },
							{
								label: 'Users',
								href: resolve('/(dev)/preview/users'),
								icon: UsersIcon,
								current: current === 'users'
							},
							{
								label: 'Audit log',
								href: resolve('/(dev)/preview/audit-log'),
								icon: ScrollTextIcon,
								current: current === 'audit'
							}
						]
					}
				]
			: [])
	]);

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<AppShell
	{user}
	navLabel="Main"
	{nav}
	{breadcrumbs}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
>
	{@render children()}
	<PreviewStates {variants} class="mt-auto" />
</AppShell>
