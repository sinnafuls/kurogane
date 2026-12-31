<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { onSetupRequired } from '#lib/api/panel.js';
	import { setupPath, signInPath } from '#lib/auth/next.js';
	import { signOut } from '#lib/auth/session.js';
	import { watchBanners } from '#lib/features/banners/banners.svelte.js';
	import SearchHost from '#lib/features/search/search-host.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { setSession } from '#lib/features/shell/session.js';
	import Unreachable from '#lib/features/shell/unreachable.svelte';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	// Set before leaving, so the page is already blank if the browser keeps a copy of it
	// for the Back button.
	let leaving = $state(false);

	// As the panel said when the page loaded, and then as this person changes it.
	let user = $derived(data.user);

	async function handleSignOut() {
		if (!(await signOut())) {
			toast.error('Could not sign out. Check your connection and try again.');
			return;
		}
		leaving = true;
		// A full load, so nothing held in memory outlives the session.
		location.assign(resolve('/sign-in'));
	}

	// The panel answered a request with "not signed in": back to the form, and then here again.
	function handleSessionEnded() {
		if (leaving) return;
		leaving = true;
		location.assign(signInPath(location.pathname + location.search));
	}

	// The panel refused a request because two-factor has to be set up first: nothing here works
	// until it is, so on to the page that does it, and then here again.
	function handleSetupRequired() {
		if (leaving) return;
		leaving = true;
		location.assign(setupPath(location.pathname + location.search));
	}

	onMount(() => {
		onSetupRequired(handleSetupRequired);
		const unwatch = data.user ? watchBanners() : undefined;
		return () => {
			onSetupRequired(undefined);
			unwatch?.();
		};
	});

	setSession({
		get user() {
			// Pages are drawn only once the panel has said who is signed in.
			if (!user) throw new Error('No session');
			return user;
		},
		changed: (next) => (user = next),
		signOut: handleSignOut,
		ended: handleSessionEnded
	});

	// A server's pages have another menu than the rest, and their own layout draws it.
	const ofServer = $derived(page.route.id?.startsWith('/(app)/servers/[id]') ?? false);

	// A page restored by the Back button was drawn for whoever was signed in at the time.
	function handlePageShow(event: PageTransitionEvent) {
		if (event.persisted) location.reload();
	}
</script>

<svelte:window onpageshow={handlePageShow} />

{#if leaving}
	<!-- Nothing to show while the browser moves on. -->
{:else if data.reachable}
	<!-- One command palette for every page, whichever shell the page draws. -->
	<SearchHost admin={data.user?.is_admin ?? false} onSessionEnded={handleSessionEnded}>
		{#if ofServer}
			{@render children()}
		{:else}
			<MainShell>
				{@render children()}
			</MainShell>
		{/if}
	</SearchHost>
{:else}
	<Unreachable onRetry={refreshAll} />
{/if}
