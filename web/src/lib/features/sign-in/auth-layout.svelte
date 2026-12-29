<!-- A page for someone who is not signed in yet: the tile beside one narrow column. -->
<script lang="ts">
	import type { Snippet } from 'svelte';
	import IronTile from './iron-tile.svelte';

	let { children }: { children: Snippet } = $props();
</script>

<div class="flex min-h-svh">
	<div
		class="hidden min-w-0 flex-[1.2_1_420px] items-center justify-center border-r border-border bg-well lg:flex"
	>
		<IronTile />
	</div>

	<main class="flex min-w-0 flex-[1_1_360px] items-center justify-center px-6 py-12">
		<div class="flex w-full max-w-[340px] flex-col gap-7">
			{@render children()}
		</div>
	</main>
</div>
