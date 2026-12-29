<!--
	"Leave server" for a server page that the panel feeds: the question, the request, and the
	way back to the list of servers.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { membersApi, watching } from '#lib/api/accounts.js';
	import { getSession } from '#lib/features/shell/session.js';
	import LeaveServerDialog from './leave-server-dialog.svelte';

	interface Props {
		open: boolean;
		/** The server's id. */
		id: string;
		name: string;
	}

	let { open = $bindable(false), id, name }: Props = $props();

	const session = getSession();

	const api = $derived(
		watching(membersApi(id), (failure) => {
			if (failure.code === 'unauthenticated') session.ended();
		})
	);
</script>

<LeaveServerDialog
	bind:open
	{api}
	userId={session.user.id}
	serverName={name}
	onLeft={() => void goto(resolve('/(app)'))}
/>
