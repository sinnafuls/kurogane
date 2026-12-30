<!-- The panel's logo, or the Fe tile until it has one. -->
<script lang="ts">
	import { branding } from '#lib/branding.svelte.js';
	import ElementTile from './element-tile.svelte';

	let { size = 32 }: { size?: 32 | 44 } = $props();
</script>

{#if branding.logo}
	<img
		src={branding.logo}
		alt={branding.name}
		style:height="{size}px"
		style:max-width="{size * 3}px"
		class="w-auto shrink-0 object-contain"
	/>
{:else}
	<ElementTile symbol="Fe" number={26} {size} accent />
{/if}
