<!-- A value to take elsewhere, with a button that copies it. -->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import { copyText } from '#lib/clipboard.js';
	import { Button } from '#lib/components/ui/button/index.js';

	interface Props {
		label: string;
		value: string;
		/** An address, which privacy mode covers. */
		isAddress?: boolean;
	}

	let { label, value, isAddress = false }: Props = $props();
</script>

<div class="flex items-center gap-2">
	<code
		class="min-w-0 flex-1 rounded-md border border-border bg-well px-2.5 py-1.5 font-mono text-xs break-all"
	>
		<span data-private={isAddress ? true : undefined}>{value}</span>
	</code>
	<Button
		variant="outline"
		size="icon"
		aria-label="Copy {label.toLowerCase()}"
		onclick={() => copyText(value, label)}
	>
		<CopyIcon aria-hidden="true" />
	</Button>
</div>
