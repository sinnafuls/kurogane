<!--
	Keeps the server's newest change current while one of its pages is shown, and shows it when
	it is under way or has failed and can be undone. It listens to the console socket, and asks
	again now and then in case that is not there or not to be had.
-->
<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { consoleSocketUrl, getServer } from '#lib/api/panel.js';
	import { ConsoleSocket } from '#lib/features/console/console-socket.js';
	import { pollWhileVisible } from '#lib/poll.js';
	import ChangeProgress from './change-progress.svelte';
	import { heardChange, latestChange, loadChange, openChange } from './state.svelte.js';

	interface Props {
		serverId: string;
		/** Whether the viewer may ask for the changes. */
		list: boolean;
		/** Whether the viewer may open the console socket. */
		console: boolean;
		manage: boolean;
		bring: boolean;
		/** False where the page has a console socket of its own that passes changes on. */
		listen: boolean;
		hidden?: boolean;
		/** Also shows a wipe or a deploy that is done and can still be rolled back. */
		done?: boolean;
	}

	let {
		serverId,
		list,
		console: mayListen,
		manage,
		bring,
		listen,
		hidden = false,
		done = false
	}: Props = $props();

	const POLL_MS = 5000;

	const change = $derived(latestChange(serverId));
	const shown = $derived(
		openChange(serverId) ??
			(change?.can_roll_back &&
			(change.status === 'failed' || (done && (change.kind === 'wipe' || change.kind === 'deploy')))
				? change
				: undefined)
	);
	// With the list to ask, a socket is only worth its history while something moves.
	const wanted = $derived(listen && mayListen && (!list || openChange(serverId) !== undefined));

	onMount(() => {
		if (!untrack(() => list)) return;
		const poller = pollWhileVisible((signal) => loadChange(serverId, signal), POLL_MS);
		return () => poller.stop();
	});

	$effect(() => {
		if (!wanted) return;
		const id = untrack(() => serverId);
		const socket = new ConsoleSocket(() => consoleSocketUrl(id), {
			change: (next) => heardChange(id, next),
			entries: () => {},
			state: () => {},
			stats: () => {},
			job: () => {},
			refused: () => {},
			connection: () => {},
			unopened: async () => {
				const result = await getServer(id);
				return result.ok || !['unauthenticated', 'forbidden', 'not_found'].includes(result.code);
			},
			ended: () => {}
		});
		untrack(() => socket.start());
		return () => socket.stop();
	});
</script>

{#if shown && !hidden}
	<div class="mx-auto w-full max-w-[1240px] px-4 pt-4 md:px-6 md:pt-6">
		<ChangeProgress {serverId} change={shown} {manage} {bring} />
	</div>
{/if}
