<!-- What the list says of a server besides its state: that it is suspended, and its tags. -->
<script lang="ts">
	import Pill from '#lib/components/app/pill.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import type { ServerSummary } from './types.js';

	let { server }: { server: ServerSummary } = $props();
</script>

{#if server.suspended || server.tags?.length}
	<span class="flex flex-wrap items-center gap-1">
		{#if server.suspended}
			<Pill tone="warning" label="Suspended" />
		{/if}
		{#each server.tags ?? [] as tag (tag)}
			<span
				class="max-w-full truncate rounded-md border border-border px-1.5 text-xs leading-5 text-text-secondary"
			>
				<UntrustedText text={tag} />
			</span>
		{/each}
	</span>
{/if}
