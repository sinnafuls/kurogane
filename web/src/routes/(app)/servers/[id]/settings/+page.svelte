<script lang="ts">
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import { settingsApi } from '#lib/features/server-settings/api.js';
	import SettingsView from '#lib/features/server-settings/settings-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const context = getServerContext();
	const api = settingsApi(context.id);
</script>

<SettingsView
	{api}
	server={context.loaded}
	isAdmin={session.user.is_admin}
	onFailure={context.failed}
	onChanged={context.refresh}
/>
