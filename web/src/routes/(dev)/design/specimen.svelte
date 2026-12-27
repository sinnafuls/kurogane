<script lang="ts">
	import type { Snippet } from 'svelte';

	interface Props {
		label: string;
		/** The state is forced with classes, because it cannot be held without real input. */
		forced?: boolean;
		class?: string;
		children: Snippet;
	}

	let { label, forced = false, class: className, children }: Props = $props();
</script>

<div class={['flex min-w-0 flex-col items-start gap-1.5', className]}>
	<span class="text-xs text-text-tertiary">{label}{forced ? ' (static)' : ''}</span>
	{@render children()}
</div>
