<script lang="ts">
	import { filesApi } from '#lib/api/files.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import SftpView from '#lib/features/sftp/sftp-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const context = getServerContext();
	const api = filesApi(context.id);

	// A suspended server grants nothing to anyone but an admin.
	const blocked = $derived(
		context.loaded.suspended && !session.user.is_admin
			? 'suspended'
			: context.loaded.status.state === 'unknown'
				? 'offline'
				: undefined
	);
</script>

<SftpView {api} {blocked} onFailure={context.refused} />
