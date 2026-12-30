<script lang="ts">
	import { onMount } from 'svelte';
	import { consoleSession } from '#lib/features/console/console-session.svelte.js';
	import ConsoleView from '#lib/features/console/console-view.svelte';
	import { popOutConsole } from '#lib/features/console/popout.js';
	import ReinstallDialog from '#lib/features/console/reinstall-dialog.svelte';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import ConsoleRow from '#lib/features/extensions/console-row.svelte';

	const context = getServerContext();
	const shown = consoleSession(context.id);
	const { live } = shown;

	let reinstalling = $state(false);
	const reinstall = () => (reinstalling = true);

	onMount(() => {
		const stop = live.start();
		const detach = context.attach({
			live,
			power: shown.power,
			download: shown.download,
			reinstall
		});
		return () => {
			detach();
			stop();
		};
	});
</script>

{#snippet below()}
	{#if live.server && context.extensions}
		<ConsoleRow
			serverId={context.id}
			slots={context.extensions.items}
			permissions={live.server.permissions}
		/>
	{/if}
{/snippet}

<ConsoleView
	{below}
	status={shown.status}
	server={shown.server}
	stats={live.stats}
	entries={live.entries}
	runFrom={live.runFrom}
	connection={live.connection}
	job={live.job}
	onSend={shown.send}
	onRetry={() => live.retry()}
	onDownload={shown.download}
	onReinstall={reinstall}
	onReconnect={() => live.reconnect()}
	onPopOut={() => popOutConsole(context.id)}
/>

{#if shown.server}
	<ReinstallDialog
		bind:open={reinstalling}
		name={shown.server.name}
		reinstall={(name) => live.reinstall(name)}
	/>
{/if}
