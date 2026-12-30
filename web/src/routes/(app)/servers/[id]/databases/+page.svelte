<script lang="ts">
	import { databasesApi } from '#lib/api/data.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import DatabasesView from '#lib/features/databases/databases-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const context = getServerContext();
	const api = databasesApi(context.id);
</script>

<DatabasesView
	{api}
	server={context.loaded}
	isAdmin={session.user.is_admin}
	onFailure={context.failed}
/>
