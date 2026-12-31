<!-- The public status page, for anyone, without signing in. -->
<script lang="ts">
	import type { components } from '#lib/api/schema.js';
	import { pageTitle } from '#lib/branding.svelte.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import StatusView from '#lib/features/status/status-view.svelte';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	let page = $state.raw<components['schemas']['StatusPage']>();
	let off = $state(false);
	let failed = $state(false);
	let now = $state(Date.now());
	let poller: Poller | undefined;

	$effect(() => {
		poller = pollWhileVisible(async (signal) => {
			try {
				// Without cookies: the answer is the same for everyone. Not from the browser's cache,
				// so that what an admin changed shows at once; the panel keeps the answer itself.
				const response = await fetch('/api/v1/status', {
					credentials: 'omit',
					cache: 'no-store',
					signal
				});
				if (response.status === 404) {
					off = true;
					page = undefined;
				} else if (response.ok) {
					const read = await response.json();
					if (signal.aborted) return;
					page = read;
					off = false;
				} else {
					throw new Error(String(response.status));
				}
				failed = false;
			} catch {
				if (!signal.aborted) failed = true;
			}
			now = Date.now();
		}, 30_000);
		return () => poller?.stop();
	});
</script>

<svelte:head>
	<title>{pageTitle(page?.title || 'Status')}</title>
</svelte:head>

{#if page}
	<StatusView {page} {now} stale={failed} />
{:else if off}
	<ErrorPage status={404} />
{:else}
	<main class="mx-auto flex w-full max-w-[760px] flex-col items-start gap-3 px-4 py-12">
		{#if failed}
			<h1 class="text-2xl leading-8 font-semibold">The panel cannot be reached</h1>
			<p class="text-text-secondary">This page tries again by itself.</p>
			<Button variant="secondary" onclick={() => poller?.now()}>Try again</Button>
		{:else}
			<p role="status" class="text-text-secondary">Loading…</p>
		{/if}
	</main>
{/if}
