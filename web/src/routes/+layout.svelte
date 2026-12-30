<script lang="ts">
	import '../app.css';
	import { Toaster } from '#lib/components/ui/sonner/index.js';
	import { preferences, rereadPreferences } from '#lib/preferences.svelte.js';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	// Before anything is drawn, so that no address shows for a moment.
	$effect.pre(() => {
		document.documentElement.toggleAttribute('data-privacy', preferences.privacy);
	});
</script>

<svelte:window onstorage={rereadPreferences} />

{@render children()}

<!-- High enough to leave the console's command line free. -->
<Toaster offset={{ bottom: 92, right: 40 }} mobileOffset={{ bottom: 92, left: 16, right: 16 }} />
