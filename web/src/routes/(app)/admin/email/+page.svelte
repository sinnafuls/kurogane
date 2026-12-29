<script lang="ts">
	import { watching } from '#lib/api/accounts.js';
	import { emailApi, type EmailApi } from '#lib/api/admin.js';
	import EmailView from '#lib/features/email/email-view.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const watched = watching(emailApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: EmailApi = {
		...watched,
		get: async (signal) => {
			const result = await watched.get(signal);
			// The panel answers so to someone who is no longer an admin.
			if (!result.ok && result.code === 'not_found') missing = true;
			return result;
		}
	};
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>Email · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<MainShell current="email" breadcrumbs={[{ label: 'Admin' }, { label: 'Email' }]}>
		<EmailView {api} />
	</MainShell>
{/if}
