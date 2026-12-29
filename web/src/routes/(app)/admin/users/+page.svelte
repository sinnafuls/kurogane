<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { usersApi, watching, type UsersApi } from '#lib/api/accounts.js';
	import { canSendEmail } from '#lib/auth/session.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import UsersView from '#lib/features/users/users-view.svelte';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);
	let email = $state(false);

	onMount(async () => {
		if (!missing) email = await canSendEmail();
	});

	const watched = watching(usersApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: UsersApi = {
		...watched,
		users: async (signal) => {
			const result = await watched.users(signal);
			// The panel answers so to someone who is no longer an admin.
			if (!result.ok && result.code === 'not_found') missing = true;
			return result;
		}
	};
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>Users · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<MainShell current="users" breadcrumbs={[{ label: 'Admin' }, { label: 'Users' }]}>
		<UsersView
			{api}
			viewer={session.user}
			{email}
			accountHref={resolve('/(app)/account')}
			onSelfChanged={() => location.assign(resolve('/(app)'))}
		/>
	</MainShell>
{/if}
