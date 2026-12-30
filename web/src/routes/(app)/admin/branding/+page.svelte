<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import BrandingView from '#lib/features/branding/branding-view.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	const missing = !session.user.is_admin;
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Branding')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<BrandingView onSessionEnded={session.ended} />
{/if}
