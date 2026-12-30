<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { onMount } from 'svelte';
	import { watching } from '#lib/api/accounts.js';
	import { notificationsApi, type NotificationsApi } from '#lib/api/notifications.js';
	import { canSendEmail } from '#lib/auth/session.js';
	import NotificationTargets from '#lib/features/notifications/notification-targets.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const watched = watching(notificationsApi('admin'), (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: NotificationsApi = {
		...watched,
		list: async (signal) => {
			const result = await watched.list(signal);
			// The panel answers so to someone who is no longer an admin.
			if (!result.ok && result.code === 'not_found') missing = true;
			return result;
		}
	};

	let email = $state<boolean>();
	onMount(async () => {
		email = await canSendEmail();
	});
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Notifications')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<NotificationTargets
		{api}
		{email}
		title="Notifications"
		description="Messages about every server and node, when something goes wrong."
		level={1}
	/>
{/if}
