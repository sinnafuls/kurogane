<script lang="ts">
	import { historyApi } from '#lib/api/history.js';
	import { notificationsApi } from '#lib/api/notifications.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import { getSession } from '#lib/features/shell/session.js';
	import Alerts from '#lib/features/usage/alerts.svelte';
	import UsageView from '#lib/features/usage/usage-view.svelte';

	const session = getSession();
	const context = getServerContext();
	const api = historyApi(context.id);
</script>

<UsageView {api} server={context.loaded} onFailure={context.failed} />
<Alerts
	{api}
	server={context.loaded}
	user={session.user}
	own={notificationsApi('account')}
	panel={notificationsApi('admin')}
	onFailure={context.failed}
/>
