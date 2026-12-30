<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { onMount } from 'svelte';
	import { getOverview, type Failure, type Overview } from '#lib/api/panel.js';
	import OverviewView from '#lib/features/overview/overview-view.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);
	let overview = $state.raw<Overview>();
	let failure = $state.raw<Failure>();
	let stale = $state('');
	let poller: Poller | undefined;

	async function load(signal?: AbortSignal) {
		const result = await getOverview(signal);
		if (signal?.aborted) return;
		if (result.ok) {
			overview = result.data;
			failure = undefined;
			stale = '';
			return;
		}
		if (result.code === 'unauthenticated') session.ended();
		// The panel answers so to someone who is no longer an admin.
		else if (result.code === 'not_found') missing = true;
		else if (overview) stale = result.message;
		else failure = result;
	}

	onMount(() => {
		if (missing) return;
		poller = pollWhileVisible(load, 15_000);
		return () => poller?.stop();
	});
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Overview')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<OverviewView
		{overview}
		{failure}
		{stale}
		onRetry={() => {
			failure = undefined;
			poller?.now();
		}}
	/>
{/if}
