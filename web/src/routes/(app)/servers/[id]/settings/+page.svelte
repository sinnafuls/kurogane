<script lang="ts">
	import { page } from '$app/state';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import { settingsApi } from '#lib/features/server-settings/api.js';
	import SettingsView from '#lib/features/server-settings/settings-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const id = $derived(page.params.id ?? '');
	const api = $derived(settingsApi(id));
</script>

{#key id}
	<ServerPage
		{id}
		page="settings"
		title="Settings"
		permission={[
			'server.rename',
			'server.reinstall',
			'server.delete',
			'network.write',
			'backups.restore'
		]}
	>
		{#snippet children(server, failed, refresh)}
			<SettingsView
				{api}
				{server}
				isAdmin={session.user.is_admin}
				onFailure={failed}
				onChanged={refresh}
			/>
		{/snippet}
	</ServerPage>
{/key}
