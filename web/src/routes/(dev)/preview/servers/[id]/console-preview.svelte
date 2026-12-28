<!--
	The console of designs 04 and 28, fed with sample data. Loaded only under `vite dev`.
	`?state=loading|error|node-offline|crashed|skipped` shows the other states.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onDestroy, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import ConsoleView from '#lib/features/console/console-view.svelte';
	import { downloadLog } from '#lib/features/console/download.js';
	import { takesCommands } from '#lib/features/console/power.js';
	import ServerShell from '#lib/features/console/server-shell.svelte';
	import type {
		ConsoleEntry,
		ConsoleServer,
		ConsoleStats,
		PowerAction
	} from '#lib/features/console/types.js';
	import { crashedEntries, find, skippedEntries, viewer, withoutReadings } from './sample.js';

	let { id }: { id: string } = $props();

	const here = $derived(resolve('/(dev)/preview/servers/[id]', { id }));
	const variant = $derived(page.url.searchParams.get('state'));

	// The load function has already turned an unknown id into the not-found page.
	const sample = untrack(() => find(id))!;

	let server = $state.raw<ConsoleServer>(sample.server);
	let stats = $state.raw<ConsoleStats>(sample.stats);
	let entries = $state.raw<ConsoleEntry[]>(sample.entries);

	// A state from the address replaces what the buttons have changed so far.
	$effect(() => {
		if (variant === 'crashed') {
			server = { ...sample.server, state: 'crashed', problem: 'Out of memory' };
			stats = withoutReadings(sample.stats);
			entries = crashedEntries();
		} else if (variant === 'node-offline') {
			server = { ...sample.server, state: 'unknown', problem: undefined };
			stats = withoutReadings(sample.stats);
			entries = sample.entries;
		} else {
			server = sample.server;
			stats = sample.stats;
			entries = variant === 'skipped' ? skippedEntries() : sample.entries;
		}
	});

	const status = $derived(
		variant === 'loading' ? 'loading' : variant === 'error' ? 'error' : 'ready'
	);
	const shown = $derived(status === 'ready' ? server : undefined);

	const timers = new Set<ReturnType<typeof setTimeout>>();
	onDestroy(() => timers.forEach(clearTimeout));

	function later(run: () => void, delay = 1500) {
		const timer = setTimeout(() => {
			timers.delete(timer);
			run();
		}, delay);
		timers.add(timer);
	}

	function print(text: string, level: 'info' | 'warn' | 'error' = 'info') {
		const seq = (entries.at(-1)?.seq ?? 0) + 1;
		entries = [...entries, { kind: 'line', seq, at: Date.now(), level, text }];
	}

	function stop(then?: () => void) {
		server = { ...server, state: 'stopping' };
		print('Stopping the server');
		later(() => {
			print('Saved the world');
			print('The server stopped');
			server = { ...server, state: 'offline' };
			stats = withoutReadings(stats);
			then?.();
		});
	}

	function start() {
		server = { ...server, state: 'starting', problem: undefined };
		stats = { ...sample.stats, startedAt: Date.now() };
		print('Starting the server');
		later(() => {
			print('Done (3.214s)! For help, type "help"');
			server = { ...server, state: 'running' };
		});
	}

	/** Changes the sample state only; nothing is sent anywhere. */
	function power(action: PowerAction) {
		if (action === 'start') start();
		else if (action === 'stop') stop();
		else if (action === 'restart') stop(() => later(start, 400));
		else {
			timers.forEach(clearTimeout);
			timers.clear();
			print('The server was killed', 'warn');
			server = { ...server, state: 'offline' };
			stats = withoutReadings(stats);
		}
	}

	/** Echoes the command and answers the few the sample knows. */
	function send(command: string) {
		if (!takesCommands(server.state)) return;
		print(`> ${command}`);
		const word = command.replace(/^\//, '').split(/\s+/)[0].toLowerCase();
		if (word === 'list') print('There are 2 of a max of 20 players online');
		else if (word === 'help') print('Commands in this preview: help, list, say, stop');
		else if (word === 'say') print(`[Server] ${command.slice(command.indexOf(word) + 4)}`);
		else if (word === 'stop') stop();
		else print(`Unknown command: ${word}`, 'warn');
	}

	function download() {
		downloadLog(server.name, entries);
	}

	function notInPreview(what: string) {
		toast(`${what} is not part of this preview.`);
	}
</script>

<svelte:head>
	<title>{shown ? `${shown.name} · ` : ''}Console · Kurogane</title>
</svelte:head>

<ServerShell
	user={viewer}
	pageHref={(target) => {
		if (target === 'console') return here;
		if (target === 'files') return resolve('/(dev)/preview/servers/[id]/files', { id });
		if (target === 'sftp') return resolve('/(dev)/preview/servers/[id]/sftp', { id });
		return `${here}#${target}`;
	}}
	current="console"
	back={{ label: 'All servers', href: resolve('/(dev)/preview/servers') }}
	breadcrumbs={[
		{ label: 'Servers', href: resolve('/(dev)/preview/servers') },
		...(shown ? [{ label: shown.name, href: here }] : []),
		{ label: 'Console' }
	]}
	onSignOut={() => notInPreview('Signing out')}
	onSearch={() => notInPreview('Search')}
	title="Console"
	server={shown}
	loading={status === 'loading'}
	onPower={power}
	onDownload={download}
>
	<ConsoleView
		{status}
		server={shown}
		{stats}
		{entries}
		onSend={send}
		onRetry={() => goto(here)}
		onDownload={download}
	/>
</ServerShell>
