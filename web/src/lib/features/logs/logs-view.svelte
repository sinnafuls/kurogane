<!-- The server's logs, newest first, to share one. -->
<script lang="ts">
	import { resolve } from '$app/paths';
	import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
	import { onMount } from 'svelte';
	import { watching } from '#lib/api/accounts.js';
	import type { GameApi, LogFile } from '#lib/api/game.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { fileSize, fullTime } from '#lib/features/files/format.js';
	import { fileHref } from '#lib/features/game/file-href.js';
	import ShareDialog from './share-dialog.svelte';

	interface Props {
		api: GameApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let logs = $state.raw<LogFile[]>();
	let failure = $state.raw<Failure>();
	let sharing = $state(false);
	let path = $state('');

	async function load() {
		failure = undefined;
		const result = await api.logs();
		if (result.ok) logs = result.data;
		else failure = result;
	}

	onMount(() => void load());

	function share(log: LogFile) {
		path = log.path;
		sharing = true;
	}

	const files = $derived(resolve('/(app)/servers/[id]/files', { id: server.id }));
</script>

<PageHeader title="Logs" description="What the server has written, newest first." level={2} />

<LoadState what="logs" {failure} loading={!logs && !failure} onRetry={() => void load()}>
	{#if logs?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><ScrollTextIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No logs yet</h3></Empty.Title>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul
			aria-label="Logs"
			class="divide-y divide-border-subtle rounded-lg border border-border bg-surface"
		>
			{#each logs ?? [] as log (log.path)}
				<li class="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
					<div class="min-w-0">
						<p class="font-mono text-sm wrap-anywhere"><UntrustedText text={log.path} /></p>
						<p class="text-xs text-text-secondary">
							{fileSize(log.size_bytes)}, {fullTime.format(Date.parse(log.at))}
						</p>
					</div>
					<div class="flex gap-2">
						{#if !log.path.endsWith('.gz')}
							<Button
								variant="ghost"
								size="sm"
								href={fileHref(files, log.path)}
								aria-label="Open {visibleText(log.path)}"
							>
								Open
							</Button>
						{/if}
						<Button
							variant="secondary"
							size="sm"
							aria-label="Share {visibleText(log.path)}"
							onclick={() => share(log)}
						>
							Share
						</Button>
					</div>
				</li>
			{/each}
		</ul>
	{/if}
</LoadState>

<ShareDialog bind:open={sharing} {api} {path} />
