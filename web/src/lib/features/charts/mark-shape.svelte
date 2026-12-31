<!-- The sign of a start, a stop or a crash: a shape of its own besides its colour. -->
<script lang="ts">
	import type { HistoryMark } from '#lib/api/history.js';

	let { kind }: { kind: HistoryMark['kind'] } = $props();
</script>

<svg viewBox="0 0 10 10" class="size-2.5 shrink-0" aria-hidden="true">
	{#if kind === 'started'}
		<path d="M1 1 9 5 1 9Z" class="fill-running" />
	{:else if kind === 'stopped'}
		<rect x="1.5" y="1.5" width="7" height="7" class="fill-text-secondary" />
	{:else}
		<path d="M1.5 1.5 8.5 8.5M8.5 1.5 1.5 8.5" class="stroke-danger" stroke-width="2.5" />
	{/if}
</svg>
