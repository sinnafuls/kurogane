<!-- The body of the console page: notices, live readings, the terminal and the command line. -->
<script lang="ts">
	import DownloadIcon from '@lucide/svelte/icons/download';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import SearchIcon from '@lucide/svelte/icons/search';
	import ServerOffIcon from '@lucide/svelte/icons/server-off';
	import XIcon from '@lucide/svelte/icons/x';
	import { tick } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import CommandInput from './command-input.svelte';
	import { entryMatches } from './format.js';
	import { takesCommands } from './power.js';
	import StatStrip from './stat-strip.svelte';
	import Terminal from './terminal.svelte';
	import type { ConsoleEntry, ConsoleServer, ConsoleStats } from './types.js';

	interface Props {
		status: 'loading' | 'ready' | 'error';
		/** Needed once `status` is ready. */
		server?: ConsoleServer;
		stats?: ConsoleStats;
		/** Oldest first. New entries are added at the end. */
		entries: ConsoleEntry[];
		onSend: (command: string) => void;
		onRetry?: () => void;
		onDownload?: () => void;
	}

	let { status, server, stats, entries, onSend, onRetry, onDownload }: Props = $props();

	// Matches the shell, which swaps the sidebar for the phone bar below Tailwind's md.
	const phone = new MediaQuery('(max-width: 767.98px)');
	const compact = $derived(phone.current);

	const unavailable = $derived.by(() => {
		if (!server) return 'Loading';
		if (server.state === 'unknown') return 'The node is offline';
		if (server.state === 'stopping') return 'The server is stopping';
		if (!takesCommands(server.state)) return 'Start the server to send commands';
		return undefined;
	});

	// The search narrows the output held by this page to the lines that contain the text.
	let searching = $state(false);
	let query = $state('');
	let searchField = $state<HTMLInputElement | null>(null);
	let searchButton = $state<HTMLElement | null>(null);

	const found = $derived.by(() => {
		if (!query.trim()) return undefined;
		const count = entries.filter((entry) => entryMatches(entry, query)).length;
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
	<div class="flex min-h-0 flex-1 flex-col md:gap-4 md:px-6 md:pt-5 md:pb-6">
		{#if server?.state === 'unknown'}
			<div class="max-md:border-b max-md:border-border max-md:p-3">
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
			<div class="max-md:border-b max-md:border-border max-md:p-3">
				<Alert.Root variant="destructive">
					<OctagonXIcon aria-hidden="true" />
					<Alert.Title>The server crashed</Alert.Title>
					<Alert.Description>
						{server.problem ? `${server.problem}. ` : ''}The output below ends where it stopped.
					</Alert.Description>
				</Alert.Root>
			</div>
		{/if}

		<StatStrip stats={status === 'ready' ? stats : undefined} {compact} />

		<section
			aria-label="Console"
			class="flex min-h-80 flex-1 flex-col md:overflow-hidden md:rounded-lg md:border md:border-border md:bg-well"
		>
			<div
				class="flex items-center justify-between border-b border-border py-1.5 pr-2 pl-4 max-md:hidden"
			>
				<h2 class="text-[13px] font-normal text-text-secondary">Live output</h2>
				<div class="flex h-8 items-center">
					{#if status === 'ready' && searching}
						<span class="mr-3 text-xs text-text-secondary" aria-live="polite">{found}</span>
						<Input
							bind:ref={searchField}
							bind:value={query}
							aria-label="Search the output"
							placeholder="Search the output"
							autocomplete="off"
							spellcheck="false"
							class="h-8 w-56 bg-surface text-[13px]"
							onkeydown={(event) => {
								if (event.key === 'Escape') void closeSearch();
							}}
						/>
						<Button
							variant="ghost"
							size="icon"
							class="size-8 text-text-secondary"
							aria-label="Close search"
							onclick={closeSearch}
						>
							<XIcon class="stroke-[1.75]" aria-hidden="true" />
						</Button>
					{:else if status === 'ready'}
						<Button
							bind:ref={searchButton}
							variant="ghost"
							size="icon"
							class="size-8 text-text-secondary"
							aria-label="Search console"
							onclick={openSearch}
						>
							<SearchIcon class="stroke-[1.75]" aria-hidden="true" />
						</Button>
					{/if}
					{#if onDownload && status === 'ready'}
						<Button
							variant="ghost"
							size="icon"
							class="size-8 text-text-secondary"
							aria-label="Download log"
							onclick={onDownload}
						>
							<DownloadIcon class="stroke-[1.75]" aria-hidden="true" />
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
			{:else}
				<Terminal {entries} {compact} {query} label="Live output" />
			{/if}

			<CommandInput {onSend} {unavailable} {compact} />
		</section>
	</div>
{/if}
