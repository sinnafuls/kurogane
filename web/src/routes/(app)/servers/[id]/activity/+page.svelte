<script lang="ts">
	import { activityApi, watching } from '#lib/api/accounts.js';
	import AuditView from '#lib/features/audit/audit-view.svelte';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';

	const context = getServerContext();
	const api = watching(activityApi(context.id), context.failed);
</script>

<AuditView {api} scope="server" />
