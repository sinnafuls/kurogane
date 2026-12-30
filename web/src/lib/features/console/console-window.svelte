<!-- A server's console alone, for a small window of its own. One instance serves one server. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { extensionsApi, type ExtensionSlot } from '#lib/api/extensions.js';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import ConsoleRow from '#lib/features/extensions/console-row.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import { consoleSession } from './console-session.svelte.js';
	import ConsoleView from './console-view.svelte';
	import PowerButtons from './power-buttons.svelte';

	let { id }: { id: string } = $props();

	// svelte-ignore state_referenced_locally
	const shown = consoleSession(id);
	const { live } = shown;
	// This window has no layout of the server's pages, so it asks for itself.
	let slots = $state.raw<ExtensionSlot[]>([]);
	onMount(() => {
		void extensionsApi.ofServer(id).then((result) => {
			if (result.ok) slots = result.data?.items ?? [];
		});
		return live.start();
	});
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if live.phase !== 'missing'}
		<title>{shown.server ? `${shown.server.name} · ` : ''}Console</title>
	{/if}
</svelte:head>

{#if live.phase === 'missing'}
	<ErrorPage status={404} />
{:else}
	{#snippet below()}
		{#if live.server}
			<ConsoleRow serverId={id} {slots} permissions={live.server.permissions} windowed />
		{/if}
	{/snippet}

	<main id="main" tabindex="-1" class="flex h-svh flex-col overflow-y-auto outline-none">
		<div
			class="flex min-h-12 shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-border px-4 py-2"
		>
			<h1 class="min-w-0 truncate text-sm font-semibold">{shown.server?.name ?? 'Console'}</h1>
			{#if shown.server}
				<StatusPill state={shown.server.state} />
				<div class="ml-auto flex gap-2">
					<PowerButtons
						state={shown.server.state}
						name={shown.server.name}
						allowed={shown.server.allowed}
						held={shown.server.changing !== undefined}
						onPower={shown.power}
					/>
				</div>
			{/if}
		</div>
		<ConsoleView
			status={shown.status}
			server={shown.server}
			entries={live.entries}
			runFrom={live.runFrom}
			connection={live.connection}
			job={live.job}
			onSend={shown.send}
			onRetry={() => live.retry()}
			onDownload={shown.download}
			onReconnect={() => live.reconnect()}
			{below}
			windowed
		/>
	</main>
{/if}
