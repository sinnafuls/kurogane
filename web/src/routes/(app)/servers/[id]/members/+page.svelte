<script lang="ts">
	import { memberInvitesApi, membersApi, watching } from '#lib/api/accounts.js';
	import { canSendEmail } from '#lib/auth/session.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import MembersView from '#lib/features/members/members-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';

	const session = getSession();
	const context = getServerContext();
	const api = watching(membersApi(context.id), context.failed);
	const invites = watching(memberInvitesApi(context.id), context.failed);

	let email = $state(false);
	onMount(() => {
		void canSendEmail().then((can) => (email = can));
	});
</script>

<MembersView
	{api}
	viewer={session.user}
	invites={email ? invites : undefined}
	onLeft={() => void goto(resolve('/(app)'))}
/>
