<!--
	Holds the command palette for every signed-in page, so each page opens the same one. The
	palette's code is fetched the first time it is opened and is not part of any page's own.
-->
<script lang="ts">
	import { afterNavigate } from '$app/navigation';
	import type { Snippet } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { setSearch } from './search.js';

	interface Props {
		admin: boolean;
		onSessionEnded: () => void;
		children: Snippet;
	}

	let { admin, onSessionEnded, children }: Props = $props();

	let open = $state(false);
	let Palette = $state.raw<typeof import('./search-palette.svelte').default>();
	let fetching = false;

	async function show() {
		// One dialog at a time: the shortcut does nothing over a form or a confirmation.
		const other = '[role="dialog"][data-state="open"], [role="alertdialog"][data-state="open"]';
		if (open || document.querySelector(other)) return;
		open = true;
		if (Palette || fetching) return;
		fetching = true;
		try {
			Palette = (await import('./search-palette.svelte')).default;
		} catch {
			open = false;
			toast.error('Search could not be loaded. Check your connection and try again.');
		} finally {
			fetching = false;
		}
	}

	setSearch({ open: show });

	// Another page, however it was reached, is no longer what the palette was opened over.
	afterNavigate(() => {
		open = false;
	});
</script>

{@render children()}

{#if Palette}
	<Palette bind:open {admin} {onSessionEnded} />
{/if}
