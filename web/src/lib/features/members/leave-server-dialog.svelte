<!-- Asks a member whether they mean to leave a server, and takes them off it. -->
<script lang="ts">
	import { toast } from 'svelte-sonner';
	import type { MembersApi } from '#lib/api/accounts.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';

	interface Props {
		open: boolean;
		api: Pick<MembersApi, 'remove'>;
		/** The member who is leaving: the person who is signed in. */
		userId: string;
		serverName: string;
		/** Called once they can no longer see the server. */
		onLeft: () => void;
	}

	let { open = $bindable(false), api, userId, serverName, onLeft }: Props = $props();
</script>

<ConfirmDialog
	bind:open
	title="Leave {serverName}?"
	description="You lose access to it at once: an open console, transfers and SFTP sessions close, and your SFTP password for it is deleted. Only someone who manages its members can add you again."
	action="Leave server"
	run={async () => {
		const result = await api.remove(userId);
		// Someone who is off it already has left.
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		toast('You left the server');
		onLeft();
	}}
/>
