<script lang="ts">
	import { backupsApi } from '#lib/api/data.js';
	import BackupsView from '#lib/features/backups/backups-view.svelte';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const context = getServerContext();
	const api = backupsApi(context.id);
</script>

<BackupsView
	{api}
	server={context.loaded}
	isAdmin={session.user.is_admin}
	onFailure={context.failed}
/>
