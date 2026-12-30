<!--
	The crashes page of design 11. A suspect is a guess from what the report says, and is
	called likely.
-->
<script lang="ts">
	import DownloadIcon from '@lucide/svelte/icons/download';
	import TriangleAlertIcon from '@lucide/svelte/icons/triangle-exclamation-point';
	import { onMount } from 'svelte';
	import { watching } from '#lib/api/accounts.js';
	import { filesApi } from '#lib/api/files.js';
	import type { Crash, CrashReport, GameApi } from '#lib/api/game.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { fullTime } from '#lib/features/files/format.js';
	import { plain } from '#lib/features/game/plain.js';
	import ShareDialog from '#lib/features/logs/share-dialog.svelte';

	interface Props {
		api: GameApi;
		server: Server;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let crashes = $state.raw<Crash[]>();
	let failure = $state.raw<Failure>();
	let selected = $state('');
	let report = $state.raw<CrashReport>();
	let reportFailure = $state('');
	let sharing = $state(false);
	let full = $state(false);

	async function load() {
		failure = undefined;
		const result = await api.crashes();
		if (!result.ok) {
			failure = result;
			return;
		}
		crashes = result.data;
		if (!selected && crashes.length > 0) void choose(crashes[0].path);
	}

	onMount(() => void load());

	async function choose(path: string) {
		selected = path;
		report = undefined;
		reportFailure = '';
		full = false;
		const result = await api.crash(path);
		if (selected !== path) return;
		if (result.ok) report = result.data;
		else reportFailure = result.message;
	}

	const title = (crash: Crash) => crash.description || crash.path;
	const download = $derived(filesApi(server.id).downloadUrl(`/${selected.replace(/^\//, '')}`));
</script>

<PageHeader
	title="Crashes"
	description="The reports the game and Java wrote, newest first."
	level={2}
/>

<LoadState what="crashes" {failure} loading={!crashes && !failure} onRetry={() => void load()}>
	{#if crashes?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><TriangleAlertIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No crash reports</h3></Empty.Title>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<div class="grid items-start gap-5 lg:grid-cols-[260px_minmax(0,1fr)]">
			<ul
				aria-label="Crash reports"
				class="max-h-[60svh] divide-y divide-border-subtle overflow-y-auto rounded-lg border border-border bg-surface"
			>
				{#each crashes ?? [] as crash (crash.path)}
					<li>
						<button
							type="button"
							aria-pressed={selected === crash.path}
							class="flex w-full flex-col items-start px-4 py-3 text-left aria-pressed:bg-border"
							onclick={() => void choose(crash.path)}
						>
							<span class="text-sm font-medium wrap-anywhere">
								<UntrustedText text={title(crash)} />
							</span>
							<span class="text-xs text-text-secondary">
								{fullTime.format(Date.parse(crash.at))}
							</span>
						</button>
					</li>
				{/each}
			</ul>

			<section
				aria-label="Report"
				class="flex min-w-0 flex-col gap-4 rounded-lg border border-border bg-surface p-4"
			>
				<div class="flex flex-wrap items-start justify-between gap-3">
					<div class="min-w-0">
						<h3 class="text-[15px] font-semibold wrap-anywhere">
							<UntrustedText text={report?.description ?? selected} />
						</h3>
						<p class="font-mono text-xs text-text-secondary wrap-anywhere">
							<UntrustedText text={selected} />
						</p>
					</div>
					<div class="flex flex-wrap gap-2">
						<Button variant="secondary" size="sm" href={download} download>
							<DownloadIcon aria-hidden="true" />Download
						</Button>
						<Button variant="secondary" size="sm" onclick={() => (sharing = true)}>
							Share log
						</Button>
					</div>
				</div>
				{#if reportFailure}
					<p role="alert" class="text-[13px] text-danger">{reportFailure}</p>
				{:else if !report}
					<p role="status" class="text-[13px] text-text-secondary">Loading the report</p>
				{:else}
					{#each report.suspects as suspect, index (index)}
						<div class="rounded-md border border-warning/40 px-3 py-2">
							<p class="text-sm font-medium wrap-anywhere">
								Likely cause: <UntrustedText text={suspect.name} />
							</p>
							<p class="text-[13px] text-text-secondary wrap-anywhere">
								<UntrustedText text={suspect.why} />
								{#if suspect.file}(<UntrustedText text={suspect.file} />){/if}
								This is a guess, so check before removing anything.
							</p>
						</div>
					{:else}
						<p class="text-[13px] text-text-secondary">The report points to no plugin or mod.</p>
					{/each}
					{#if report.exception || report.stack.length > 0}
						<!-- A region that scrolls has to be reachable from the keyboard. -->
						<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
						<pre
							tabindex="0"
							aria-label="Stack trace"
							class="max-h-96 overflow-auto rounded-md bg-well p-3 font-mono text-xs">{plain(
								[report.exception ?? '', ...report.stack].join('\n')
							)}</pre>
					{/if}
					<div>
						<Button variant="ghost" size="sm" aria-expanded={full} onclick={() => (full = !full)}>
							{full ? 'Hide the full report' : 'Show the full report'}
						</Button>
					</div>
					{#if full}
						<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
						<pre
							tabindex="0"
							aria-label="Full report"
							class="max-h-[70svh] overflow-auto rounded-md bg-well p-3 font-mono text-xs">{plain(
								report.text
							)}</pre>
					{/if}
				{/if}
			</section>
		</div>
	{/if}
</LoadState>

<ShareDialog bind:open={sharing} {api} path={selected} />
