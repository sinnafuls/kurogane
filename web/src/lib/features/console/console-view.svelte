<!-- The body of the console page: notices, live readings, the terminal and the command line. -->
<script lang="ts">
	import DownloadIcon from '@lucide/svelte/icons/download';
	import ExternalLinkIcon from '@lucide/svelte/icons/external-link';
	import LoaderCircleIcon from '@lucide/svelte/icons/loader-circle';
	import LockIcon from '@lucide/svelte/icons/lock';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import SearchIcon from '@lucide/svelte/icons/search';
	import ServerOffIcon from '@lucide/svelte/icons/server-off';
	import UnplugIcon from '@lucide/svelte/icons/unplug';
	import XIcon from '@lucide/svelte/icons/x';
	import { tick, untrack, type Snippet } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import CommandInput from './command-input.svelte';
	import { entryMatches } from './format.js';
	import { takesCommands } from './power.js';
	import { runEntries } from './run.js';
	import CloneProgress from './clone-progress.svelte';
	import StatStrip from './stat-strip.svelte';
	import Terminal from './terminal.svelte';
	import type {
		Connection,
		ConsoleEntry,
		ConsoleJob,
		ConsoleServer,
		ConsoleStats
	} from './types.js';

	interface Props {
		status: 'loading' | 'ready' | 'error';
		/** Needed once `status` is ready. */
		server?: ConsoleServer;
		stats?: ConsoleStats;
		/** Oldest first. New entries are added at the end. */
		entries: ConsoleEntry[];
		/** Where the output of the current or last run begins. Zero shows all. */
		runFrom?: number;
		/** The console socket. Null when the viewer may not read this console. Left out, it is open. */
		connection?: Connection | null;
		/** The install or reinstall under way, if the panel has told of one. */
		job?: ConsoleJob;
		onSend: (command: string) => void;
		onRetry?: () => void;
		onDownload?: () => void;
		/** Opens the reinstall confirmation. Offered after a failed install. */
		onReinstall?: () => void;
		/** Opens the console again after the panel closed it. */
		onReconnect?: () => void;
		/** Adds the button that opens the console in a window of its own. */
		onPopOut?: () => void;
		/** For that window: the output and the command line alone, filling it at any size. */
		windowed?: boolean;
		/** What extensions put under the console. */
		below?: Snippet;
	}

	let {
		status,
		server,
		stats,
		entries,
		runFrom = 0,
		connection = 'open',
		job,
		onSend,
		onRetry,
		onDownload,
		onReinstall,
		onReconnect,
		onPopOut,
		windowed = false,
		below
	}: Props = $props();

	// Matches the shell, which swaps the sidebar for the phone bar below Tailwind's md.
	const phone = new MediaQuery('(max-width: 767.98px)');
	const compact = $derived(!windowed && phone.current);
	const notice = $derived(
		windowed ? 'border-b border-border p-3' : 'max-md:border-b max-md:border-border max-md:p-3'
	);

	const unavailable = $derived.by(() => {
		if (!server) return 'Loading';
		if (connection === null) return 'No access to this console';
		if (server.canWrite === false) return compact ? 'Read only' : 'You can read this console only';
		if (server.state === 'unknown') return 'The node is offline';
		if (connection === 'connecting') return 'Connecting';
		if (connection === 'reconnecting') return 'Reconnecting';
		if (connection === 'closed') return 'The console is closed';
		if (server.state === 'stopping') return 'The server is stopping';
		if (!takesCommands(server.state))
			return compact ? 'The server is not running' : 'Start the server to send commands';
		return undefined;
	});

	// Output of earlier runs is left out until it is asked for, and again from the next start.
	const run = $derived(runEntries(entries, runFrom));
	let earlier = $derived.by(() => {
		void runFrom;
		return false;
	});
	const visible = $derived(earlier ? entries : run);

	// The search narrows the output held by this page to the lines that contain the text.
	let searching = $state(false);
	let query = $state('');
	let searchField = $state<HTMLInputElement | null>(null);
	let searchButton = $state<HTMLElement | null>(null);

	const found = $derived.by(() => {
		if (!query.trim()) return undefined;
		const count = visible.filter((entry) => entryMatches(entry, query)).length;
		if (count === 0) return 'No matching lines';
		return count === 1 ? '1 matching line' : `${count} matching lines`;
	});

	async function openSearch() {
		searching = true;
		await tick();
		searchField?.focus();
	}

	async function closeSearch() {
		searching = false;
		query = '';
		await tick();
		searchButton?.focus();
	}

	// The search field is in the header that only wide screens have.
	$effect(() => {
		if (compact || status !== 'ready') {
			searching = false;
			query = '';
		}
	});

	const reconnecting = $derived(status === 'ready' && connection === 'reconnecting');

	/** What went wrong as a sentence of its own. A text that already ends one gets no second full stop. */
	const problemSentence = $derived.by(() => {
		const text = server?.problem?.trim();
		if (!text) return '';
		return /[.!?…]$/.test(text) ? `${text} ` : `${text}. `;
	});

	let reinstallButton = $state<HTMLElement | null>(null);

	// The notice of a failed install goes away once a reinstall begins, and its button with
	// it. Focus that was on the button moves to the page instead of being lost.
	$effect.pre(() => {
		if (server?.state === 'install_failed') return;
		const button = untrack(() => reinstallButton);
		if (!button || document.activeElement !== button) return;
		const main = button.closest<HTMLElement>('main');
		void tick().then(() => main?.focus());
	});

	/** Reconnect removes the notice its button is in, so focus moves to the page first. */
	function reconnect(event: MouseEvent) {
		if (event.currentTarget instanceof HTMLElement) {
			event.currentTarget.closest<HTMLElement>('main')?.focus();
		}
		onReconnect?.();
	}

	const installing = $derived.by(() => {
		const again = job?.kind === 'reinstall';
		if (job?.status === 'pending') {
			return {
				title: again ? 'Waiting to reinstall' : 'Waiting to install',
				text: 'The node has not begun yet. Output from the install script appears below.'
			};
		}
		return {
			title: again ? 'Reinstalling' : 'Installing',
			text: 'The install script is running. Its output appears below.'
		};
	});

	const skeletonRows = ['w-72', 'w-48', 'w-64', 'w-80', 'w-56', 'w-72', 'w-40', 'w-64'];
</script>

{#if status === 'error'}
	<div class="flex flex-1 flex-col p-4 md:p-6">
		<Empty.Root class="border" role="alert">
			<Empty.Header>
				<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>Could not load the console</h2></Empty.Title>
				<Empty.Description>
					The panel did not answer. Check your connection and try again.
				</Empty.Description>
			</Empty.Header>
			{#if onRetry}
				<Empty.Content>
					<Button variant="secondary" onclick={onRetry}>Retry</Button>
				</Empty.Content>
			{/if}
		</Empty.Root>
	</div>
{:else}
	<div class={['flex min-h-0 flex-1 flex-col', !windowed && 'md:gap-4 md:px-6 md:pt-5 md:pb-6']}>
		{#if server && connection === 'closed'}
			<div class={notice}>
				<Alert.Root>
					<UnplugIcon aria-hidden="true" />
					<Alert.Title>The console was closed</Alert.Title>
					<Alert.Description>
						The panel ended the connection. The output below is the last received.
						{#if onReconnect}
							<div class="mt-2.5">
								<Button variant="secondary" size="sm" onclick={reconnect}>Reconnect</Button>
							</div>
						{/if}
					</Alert.Description>
				</Alert.Root>
			</div>
		{:else if server?.state === 'unknown'}
			<div class={notice}>
				<Alert.Root>
					<ServerOffIcon aria-hidden="true" />
					<Alert.Title>The node {server.node} is offline</Alert.Title>
					<Alert.Description>
						The server cannot be reached, so its state is unknown. The output below is the last
						received.
					</Alert.Description>
				</Alert.Root>
			</div>
		{:else if server?.state === 'crashed'}
			<div class={notice}>
				<Alert.Root variant="destructive">
					<OctagonXIcon aria-hidden="true" />
					<Alert.Title>The server crashed</Alert.Title>
					<Alert.Description>
						{problemSentence}The output below ends where it stopped.
					</Alert.Description>
				</Alert.Root>
			</div>
		{:else if server?.suspended}
			<div class={notice}>
				<Alert.Root>
					<LockIcon aria-hidden="true" />
					<Alert.Title>This server is suspended</Alert.Title>
					<Alert.Description>
						{#if connection === null}
							It is stopped, and its console, files and SFTP are closed until an admin lifts the
							suspension.
						{:else}
							It is stopped. Only admins can start it or open its console.
						{/if}
					</Alert.Description>
				</Alert.Root>
			</div>
		{:else if server?.state === 'install_failed'}
			<div class={notice}>
				<Alert.Root variant="destructive">
					<OctagonXIcon aria-hidden="true" />
					<Alert.Title>The install failed</Alert.Title>
					<Alert.Description>
						{problemSentence}The output below ends where it stopped.
						{#if server.canReinstall && onReinstall}
							<div class="mt-2.5">
								<Button
									bind:ref={reinstallButton}
									variant="secondary"
									size="sm"
									onclick={onReinstall}
								>
									Reinstall
								</Button>
							</div>
						{/if}
					</Alert.Description>
				</Alert.Root>
			</div>
		{:else if server?.state === 'installing' && job?.kind === 'clone'}
			<div class={notice}>
				<CloneProgress {server} progress={job.progress ?? null} />
			</div>
		{:else if server?.state === 'installing'}
			<div class={notice}>
				<Alert.Root>
					<LoaderCircleIcon class="animate-spin motion-reduce:animate-none" aria-hidden="true" />
					<Alert.Title>{installing.title}</Alert.Title>
					<Alert.Description>{installing.text}</Alert.Description>
				</Alert.Root>
			</div>
		{/if}

		<p class="sr-only" role="status">{reconnecting ? 'Reconnecting to the console' : ''}</p>

		{#if !windowed}
			<StatStrip stats={status === 'ready' ? stats : undefined} {compact} />
		{/if}

		<section
			aria-label="Console"
			class={[
				'flex flex-1 flex-col',
				windowed
					? 'min-h-40 bg-well'
					: 'min-h-80 md:overflow-hidden md:rounded-lg md:border md:border-border md:bg-well'
			]}
		>
			<div
				class={[
					'flex items-center justify-between gap-3 border-b border-border py-1.5 pr-2 pl-4',
					!windowed && 'max-md:hidden'
				]}
			>
				<div class="flex items-baseline gap-3">
					<h2 class="text-[13px] font-normal text-text-secondary">Live output</h2>
					{#if reconnecting}
						<span class="text-xs text-text-tertiary" aria-hidden="true">Reconnecting…</span>
					{/if}
				</div>
				<div class="flex h-(--control-height) items-center">
					{#if status === 'ready' && searching}
						<span class="mr-3 text-xs text-text-secondary" aria-live="polite">{found}</span>
						<Input
							bind:ref={searchField}
							bind:value={query}
							aria-label="Search the output"
							placeholder="Search the output"
							autocomplete="off"
							spellcheck="false"
							class="w-56 max-sm:w-40"
							onkeydown={(event) => {
								if (event.key === 'Escape') void closeSearch();
							}}
						/>
						<Button
							variant="ghost"
							size="icon"
							class="text-text-secondary"
							aria-label="Close search"
							onclick={closeSearch}
						>
							<XIcon aria-hidden="true" />
						</Button>
					{:else if status === 'ready'}
						<Button
							bind:ref={searchButton}
							variant="ghost"
							size="icon"
							class="text-text-secondary"
							aria-label="Search console"
							onclick={openSearch}
						>
							<SearchIcon aria-hidden="true" />
						</Button>
					{/if}
					{#if onDownload && status === 'ready'}
						<Button
							variant="ghost"
							size="icon"
							class="text-text-secondary"
							aria-label="Download log"
							onclick={onDownload}
						>
							<DownloadIcon aria-hidden="true" />
						</Button>
					{/if}
					{#if onPopOut && status === 'ready'}
						<Button
							variant="ghost"
							size="icon"
							class="text-text-secondary"
							aria-label="Open the console in a new window"
							onclick={onPopOut}
						>
							<ExternalLinkIcon aria-hidden="true" />
						</Button>
					{/if}
				</div>
			</div>

			{#if status === 'loading'}
				<div class="flex min-h-0 flex-1 flex-col gap-2.5 bg-well px-4 py-3 md:p-4" aria-busy="true">
					<span class="sr-only">Loading the console</span>
					{#each skeletonRows as width, index (index)}
						<Skeleton class={['h-3 max-w-full', width]} />
					{/each}
				</div>
			{:else if connection === null}
				<div class="flex min-h-0 flex-1 items-center justify-center bg-well p-6">
					<Empty.Root>
						<Empty.Header>
							<Empty.Media variant="icon"><LockIcon aria-hidden="true" /></Empty.Media>
							<Empty.Title>
								{server?.suspended ? 'The console is closed' : 'No access to this console'}
							</Empty.Title>
							<Empty.Description>
								{#if server?.suspended}
									A suspended server's output can be read by admins only.
								{:else}
									Your access to this server does not include reading its output.
								{/if}
							</Empty.Description>
						</Empty.Header>
					</Empty.Root>
				</div>
			{:else}
				<Terminal
					entries={visible}
					from={earlier ? 0 : runFrom}
					offline={server?.state === 'offline' ||
						server?.state === 'asleep' ||
						server?.state === 'crashed'}
					earlier={run.length < entries.length ? earlier : undefined}
					onEarlier={() => (earlier = !earlier)}
					{compact}
					{query}
					label="Live output"
				/>
			{/if}

			<CommandInput {onSend} {unavailable} {compact} />
		</section>

		{@render below?.()}
	</div>
{/if}
