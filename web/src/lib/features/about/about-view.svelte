<!--
	What is running: always Kurogane, whatever the panel is called, with its version, licence and
	source. See docs/api/about.md.
-->
<script lang="ts">
	import { onMount } from 'svelte';
	import { request, type Failure } from '#lib/api/panel.js';
	import type { components } from '#lib/api/schema.js';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';

	type About = components['schemas']['About'];

	let { onSessionEnded }: { onSessionEnded: () => void } = $props();

	// The licences of what is built in. A development build may have neither file.
	const files = [
		{ href: '/licenses.txt', label: 'Web app' },
		{ href: '/rust-licenses.txt', label: 'Panel and daemon' }
	];

	let about = $state.raw<About>();
	let failure = $state.raw<Failure>();
	let present = $state.raw<typeof files>([]);

	/** The panel answers a file it does not have with the page of the app, so the type tells. */
	async function has(href: string): Promise<boolean> {
		try {
			const answer = await fetch(href, { method: 'HEAD', signal: AbortSignal.timeout(30_000) });
			return answer.ok && (answer.headers.get('content-type') ?? '').startsWith('text/plain');
		} catch {
			return false;
		}
	}

	async function load() {
		failure = undefined;
		const result = await request<About>('GET', '/about');
		if (result.ok) {
			about = result.data;
			return;
		}
		if (result.code === 'unauthenticated') onSessionEnded();
		failure = result;
	}

	onMount(async () => {
		void load();
		const found = await Promise.all(files.map((file) => has(file.href)));
		present = files.filter((_, index) => found[index]);
	});

	const row = 'flex flex-col gap-1 border-t border-border px-4 py-3 sm:flex-row sm:gap-4 sm:px-5';
	const term = 'w-40 shrink-0 text-[13px] text-text-secondary sm:py-0.5';
	const link =
		'inline-flex min-w-0 items-center rounded-sm underline underline-offset-4 wrap-anywhere pointer-coarse:min-h-11';
</script>

<PageHeader title="About" description="The software this panel runs on." />

<LoadState what="version" {failure} loading={!about} onRetry={load}>
	{#if about}
		<div class="w-full max-w-[720px] overflow-hidden rounded-lg border border-border bg-surface">
			<div class="flex items-center gap-3 px-4 py-4 sm:px-5">
				<ElementTile symbol="Fe" number={26} size={44} accent />
				<h2 class="text-lg font-semibold tracking-tight">Kurogane</h2>
			</div>
			<dl class="text-sm">
				<div class={row}>
					<dt class={term}>Version</dt>
					<dd class="font-mono">{about.version}</dd>
				</div>
				<div class={row}>
					<dt class={term}>Commit</dt>
					<dd class={about.commit ? 'font-mono' : 'text-text-secondary'}>
						{about.commit?.slice(0, 7) ?? 'Not recorded in this build'}
					</dd>
				</div>
				<div class={row}>
					<dt class={term}>Licence</dt>
					<dd class="min-w-0">
						<a class={link} href="https://www.gnu.org/licenses/agpl-3.0.html" rel="noreferrer">
							{about.licence}
						</a>
					</dd>
				</div>
				<div class={row}>
					<dt class={term}>Source code</dt>
					<dd class="min-w-0">
						<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
						<a class={link} href={about.source_url} rel="noreferrer">{about.source_url}</a>
					</dd>
				</div>
				{#if present.length > 0}
					<div class={row}>
						<dt class={term}>Third-party licences</dt>
						<dd class="flex min-w-0 flex-wrap gap-x-4 gap-y-1">
							{#each present as file (file.href)}
								<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
								<a class={link} href={file.href} rel="external">{file.label}</a>
							{/each}
						</dd>
					</div>
				{/if}
			</dl>
			<p class="border-t border-border px-4 py-3 text-[13px] text-text-secondary sm:px-5">
				Kurogane sends no telemetry.
			</p>
		</div>
	{/if}
</LoadState>
