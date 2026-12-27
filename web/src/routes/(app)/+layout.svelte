<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import ServerIcon from '@lucide/svelte/icons/server';
	import { toast } from 'svelte-sonner';
	import { signOut } from '#lib/auth/session.js';
	import AppShell from '#lib/components/app/app-shell.svelte';
	import type { NavGroup } from '#lib/components/app/app-shell.js';
	import Unreachable from '#lib/features/shell/unreachable.svelte';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	const home = resolve('/(app)');

	const nav = $derived<NavGroup[]>([
		{
			items: [
				{ label: 'Servers', href: home, icon: ServerIcon, current: page.url.pathname === home }
			]
		}
	]);

	// Set before leaving, so the page is already blank if the browser keeps a copy of it
	// for the Back button.
	let leaving = $state(false);

	async function handleSignOut() {
		if (!(await signOut())) {
			toast.error('Could not sign out. Check your connection and try again.');
			return;
		}
		leaving = true;
		// A full load, so nothing held in memory outlives the session.
		location.assign(resolve('/sign-in'));
	}

	// A page restored by the Back button was drawn for whoever was signed in at the time.
	function handlePageShow(event: PageTransitionEvent) {
		if (event.persisted) location.reload();
	}
</script>

<svelte:window onpageshow={handlePageShow} />

{#if leaving}
	<!-- Nothing to show while the browser moves on. -->
{:else if data.reachable}
	<AppShell
		user={data.user}
		navLabel="Main"
		{nav}
		breadcrumbs={[{ label: 'Servers' }]}
		onSignOut={handleSignOut}
	>
		{@render children()}
	</AppShell>
{:else}
	<Unreachable onRetry={refreshAll} />
{/if}
