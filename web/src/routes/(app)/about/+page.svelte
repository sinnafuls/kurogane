<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import AboutView from '#lib/features/about/about-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
</script>

<svelte:head>
	<title>{pageTitle('About')}</title>
</svelte:head>

<AboutView onSessionEnded={session.ended} />
