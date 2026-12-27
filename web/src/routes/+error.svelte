<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import { Button } from '#lib/components/ui/button/index.js';

	const missing = $derived(page.status === 404);
	const title = $derived(missing ? 'Page not found' : 'Something went wrong');
</script>

<svelte:head>
	<title>{title} · Kurogane</title>
</svelte:head>

<main class="flex min-h-svh items-center justify-center px-6 py-12">
	<div class="flex w-full max-w-[340px] flex-col gap-7">
		<ElementTile symbol="Fe" number={26} size={44} accent />
		<div class="flex flex-col gap-1.5">
			<p class="font-mono text-xs text-text-tertiary">Error {page.status}</p>
			<h1 class="text-2xl leading-8 font-semibold tracking-[-0.02em]">{title}</h1>
			<p class="text-text-secondary">
				{#if missing}
					Nothing in this panel has that address. It may have been moved or removed.
				{:else}
					This page could not be shown. Reload it, or go back to your servers.
				{/if}
			</p>
		</div>
		<div class="flex gap-2">
			<Button href={resolve('/(app)')}>Go to servers</Button>
			{#if !missing}
				<Button variant="secondary" onclick={() => location.reload()}>Reload</Button>
			{/if}
		</div>
	</div>
</main>
