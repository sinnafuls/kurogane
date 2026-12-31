<!-- The public status page (docs/api/status-page.md). Everything an admin wrote is shown as text. -->
<script lang="ts">
	import type { components } from '#lib/api/schema.js';
	import { branding } from '#lib/branding.svelte.js';
	import { ago } from '#lib/time.js';

	type StatusPage = components['schemas']['StatusPage'];
	type Server = components['schemas']['StatusServer'];
	type Incident = components['schemas']['StatusIncident'];

	let { page, now, stale }: { page: StatusPage; now: number; stale: boolean } = $props();

	const STATES = {
		up: ['Up', 'text-running'],
		starting: ['Starting', 'text-warning'],
		down: ['Down', 'text-danger'],
		stopped: ['Stopped', 'text-text-secondary'],
		unknown: ['Unknown', 'text-warning']
	} as const;
	const INCIDENTS = {
		investigating: ['Investigating', 'text-danger'],
		identified: ['Identified', 'text-warning'],
		watching: ['Watching', 'text-warning'],
		resolved: ['Resolved', 'text-running']
	} as const;

	const when = new Intl.DateTimeFormat('en-GB', { dateStyle: 'medium', timeStyle: 'short' });
	const day = new Intl.DateTimeFormat('en-GB', {
		day: 'numeric',
		month: 'short',
		year: 'numeric',
		timeZone: 'UTC'
	});

	const open = $derived(page.incidents.filter((incident) => !incident.ended_at));
	const past = $derived(page.incidents.filter((incident) => incident.ended_at));

	const percent = (uptime: number) => `${uptime}%`;
	const dayName = (date: string) => day.format(new Date(date));

	/** A day is told apart by its height as well as by its colour. */
	function bar(uptime: number | null): string {
		if (uptime === null) return 'h-1 bg-border-strong';
		if (uptime >= 100) return 'h-full bg-running';
		return uptime >= 95 ? 'h-2/3 bg-warning' : 'h-1/3 bg-danger';
	}

	const short = (server: Server) =>
		server.days.filter((one) => one.uptime !== null && one.uptime < 100).reverse();

	function summary(server: Server): string {
		if (server.uptime === null) return 'No counts yet';
		const first = server.days.find((one) => one.uptime !== null);
		const since = first && first !== server.days[0] ? `since ${dayName(first.date)}` : null;
		return `${percent(server.uptime)} uptime ${since ?? 'in the last 90 days'}`;
	}
</script>

{#snippet incident(one: Incident)}
	<article class="flex flex-col gap-2 border-t border-border-subtle px-4 py-3 first:border-t-0">
		<div class="flex flex-wrap items-baseline justify-between gap-x-3">
			<h3 class="min-w-0 font-medium wrap-anywhere"><bdi>{one.title}</bdi></h3>
			<span class={INCIDENTS[one.state][1]}>{INCIDENTS[one.state][0]}</span>
		</div>
		<p class="text-xs text-text-tertiary">
			Began {when.format(new Date(one.began_at))}{#if one.ended_at}, over {when.format(
					new Date(one.ended_at)
				)}{/if}
		</p>
		<ol class="flex flex-col gap-2">
			{#each one.updates as update, at (at)}
				<li>
					<p class="text-xs text-text-tertiary">
						{INCIDENTS[update.state][0]} · {when.format(new Date(update.at))}
					</p>
					<p class="wrap-anywhere whitespace-pre-line text-text-secondary">{update.text}</p>
				</li>
			{/each}
		</ol>
	</article>
{/snippet}

<main class="mx-auto flex w-full max-w-[760px] flex-col gap-5 px-4 py-8 sm:py-12">
	<header class="flex flex-col gap-3">
		<p class="flex items-center gap-2 text-text-secondary">
			{#if branding.logo}
				<img src={branding.logo} alt="" class="size-6 object-contain" />
			{/if}
			<span class="min-w-0 wrap-anywhere">{branding.name}</span>
		</p>
		<h1 class="text-2xl leading-8 font-semibold tracking-[-0.02em] wrap-anywhere">
			<bdi>{page.title || 'Status'}</bdi>
		</h1>
		{#if page.text}
			<p class="wrap-anywhere whitespace-pre-line text-text-secondary">{page.text}</p>
		{/if}
		<p class="text-xs text-text-tertiary">Updated {ago(Date.parse(page.updated_at), now)}</p>
		<p role="status" class="text-warning empty:hidden">
			{#if stale}The panel cannot be reached. This is what it last said.{/if}
		</p>
	</header>

	{#if open.length > 0}
		<section aria-labelledby="open" class="rounded-lg border border-border bg-surface">
			<h2 id="open" class="border-b border-border-subtle px-4 py-3 font-semibold">
				Current incidents
			</h2>
			{#each open as one, at (at)}{@render incident(one)}{/each}
		</section>
	{/if}

	{#if page.maintenance.length > 0}
		<section aria-labelledby="maintenance" class="rounded-lg border border-border bg-surface">
			<h2 id="maintenance" class="px-4 py-3 font-semibold">Maintenance</h2>
			{#each page.maintenance as one, at (at)}
				<article class="flex flex-col gap-1 border-t border-border-subtle px-4 py-3">
					<div class="flex flex-wrap items-baseline justify-between gap-x-3">
						<h3 class="min-w-0 font-medium wrap-anywhere"><bdi>{one.title}</bdi></h3>
						{#if Date.parse(one.from) <= now}
							<span class="text-warning">Under way</span>
						{:else}
							<span class="text-text-secondary">Planned</span>
						{/if}
					</div>
					<p class="text-xs text-text-tertiary">
						{when.formatRange(new Date(one.from), new Date(one.until))}
					</p>
					<p class="wrap-anywhere whitespace-pre-line text-text-secondary">{one.text}</p>
				</article>
			{/each}
		</section>
	{/if}

	<section aria-labelledby="servers" class="rounded-lg border border-border bg-surface">
		<h2 id="servers" class="px-4 py-3 font-semibold">Servers</h2>
		{#each page.servers as server (server.label)}
			{const below = $derived(short(server))}
			<article class="flex flex-col gap-2 border-t border-border-subtle px-4 py-3">
				<div class="flex flex-wrap items-baseline justify-between gap-x-3">
					<h3 class="min-w-0 font-medium wrap-anywhere"><bdi>{server.label}</bdi></h3>
					<span class={STATES[server.state][1]}>{STATES[server.state][0]}</span>
				</div>
				<div
					role="img"
					aria-label="{server.label}: {summary(server)}. {below.length} days with downtime."
					class="grid h-7 grid-cols-[repeat(90,minmax(0,1fr))] items-end gap-px"
				>
					{#each server.days as one (one.date)}
						<span
							class="rounded-[1px] {bar(one.uptime)}"
							title="{dayName(one.date)}: {one.uptime === null
								? 'not counted'
								: percent(one.uptime)}"
						></span>
					{/each}
				</div>
				<p class="text-xs text-text-tertiary">{summary(server)}</p>
				{#if below.length > 0}
					<details class="text-xs text-text-secondary">
						<summary class="w-fit cursor-pointer py-1 pointer-coarse:py-3">
							Days with downtime ({below.length})
						</summary>
						<ul>
							{#each below as one (one.date)}
								<li>{dayName(one.date)}: {percent(one.uptime ?? 0)}</li>
							{/each}
						</ul>
					</details>
				{/if}
			</article>
		{:else}
			<p class="border-t border-border-subtle px-4 py-3 text-text-secondary">
				No servers are shown here.
			</p>
		{/each}
	</section>

	{#if past.length > 0}
		<section aria-labelledby="past" class="rounded-lg border border-border bg-surface">
			<h2 id="past" class="border-b border-border-subtle px-4 py-3 font-semibold">
				Past incidents
			</h2>
			{#each past as one, at (at)}{@render incident(one)}{/each}
		</section>
	{/if}
</main>
