<script lang="ts">
	import { reinstallServer } from '#lib/api/panel.js';
	import { openChange } from '#lib/features/changes/state.svelte.js';
	import { consoleServer } from '#lib/features/console/from-api.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import { getSession } from '#lib/features/shell/session.js';
	import { startupApi } from '#lib/features/startup/api.js';
	import StartupView from '#lib/features/startup/startup-view.svelte';

	const session = getSession();
	const context = getServerContext();
	const api = startupApi(context.id);

	const server = $derived(context.loaded);
	const blocked = $derived.by(() => {
		const server = context.loaded;
		if (server.suspended && !session.user.is_admin) return 'suspended';
		const state = server.status.state;
		if (state === 'created' || state === 'installing') return 'installing';
		if (openChange(server.id)) return 'changing';
		return state === 'unknown' ? 'offline' : undefined;
	});
	const canReinstall = $derived(consoleServer(server).canReinstall);

	async function reinstall(name: string) {
		const result = await reinstallServer(context.id, name);
		if (result.ok) context.refresh();
		else if (result.code === 'unauthenticated') session.ended();
		return result;
	}
</script>

<StartupView
	{api}
	admin={session.user.is_admin}
	canWrite={server.permissions.includes('startup.write')}
	canCommand={server.permissions.includes('startup.command')}
	{blocked}
	onFailure={context.refused}
	reinstall={canReinstall && !blocked ? { name: server.name, run: reinstall } : undefined}
/>
