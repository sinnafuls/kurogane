<script lang="ts">
	import { refreshAll } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { toast } from 'svelte-sonner';
	import { accountApi, watching } from '#lib/api/accounts.js';
	import { leaveTo } from '#lib/auth/navigate.js';
	import { setupPath, signInPath } from '#lib/auth/next.js';
	import { signOut } from '#lib/auth/session.js';
	import Unreachable from '#lib/features/shell/unreachable.svelte';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import SetupPage from '#lib/features/two-factor/setup-page.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	// Set before leaving, so that nothing is asked of a session that is over.
	let leaving = $state(false);

	const api = watching(accountApi, (failure) => {
		if (failure.code !== 'unauthenticated' || leaving) return;
		leaving = true;
		location.assign(signInPath(setupPath(data.next)));
	});

	async function handleSignOut() {
		if (!(await signOut())) {
			toast.error('Could not sign out. Check your connection and try again.');
			return;
		}
		leaving = true;
		// A full load, so nothing held in memory outlives the session.
		location.assign(resolve('/sign-in'));
	}
</script>

<svelte:head>
	<title>Set up two-factor · Kurogane</title>
</svelte:head>

{#if leaving}
	<!-- Nothing to show while the browser moves on. -->
{:else if data.reachable}
	<AuthLayout>
		<SetupPage
			{api}
			username={data.user.username}
			onDone={() => void leaveTo(data.next)}
			onSignOut={handleSignOut}
		/>
	</AuthLayout>
{:else}
	<Unreachable onRetry={refreshAll} />
{/if}
