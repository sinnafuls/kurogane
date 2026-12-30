<!-- How a node gets the panel's build of its daemon. The panel cannot start that by itself. -->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import type { Node } from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';

	interface Props {
		open: boolean;
		node: Node | undefined;
	}

	let { open = $bindable(false), node }: Props = $props();

	const command = 'sudo akagane update';

	const text = $derived.by(() => {
		switch (node?.update) {
			case 'current':
				return 'This node runs the same Akagane as the panel has. There is nothing to update.';
			case 'available':
				return 'The panel has another build of Akagane than this node runs.';
			case 'unavailable':
				return `The panel has no build of Akagane for this node’s processor (${visibleText(node.system?.arch ?? 'unknown')}). Update it by hand, as the guide for installing a node describes.`;
			default:
				return node?.state === 'online'
					? 'This node does not say which build of Akagane it runs. One from before the update command has to be replaced by hand once, as the guide for installing a node describes.'
					: 'The node is not connected, so the panel cannot tell which build of Akagane it runs.';
		}
	});
	const shown = $derived(node?.update === 'available' || node?.update === 'unknown');
</script>

<Dialog.Root bind:open>
	<Dialog.Content>
		<Dialog.Header>
			<Dialog.Title>Update {visibleText(node?.name ?? '')}</Dialog.Title>
			<Dialog.Description aria-live="polite">{text}</Dialog.Description>
		</Dialog.Header>
		{#if shown}
			<div class="flex flex-col gap-1.5">
				<h3 class="text-[13px] font-medium">Run this on the node</h3>
				<div
					class="flex items-start gap-2 rounded-md border border-border bg-well py-1.5 pr-1.5 pl-3"
				>
					<code class="min-w-0 flex-1 py-1 font-mono text-xs leading-5">{command}</code>
					<Button
						variant="secondary"
						size="sm"
						aria-label="Copy command"
						onclick={() => copyText(command, 'Command')}
					>
						<CopyIcon aria-hidden="true" />Copy
					</Button>
				</div>
				<p class="text-[13px] leading-5 text-text-secondary">
					It fetches Akagane from this panel and restarts it. Game servers keep running. If the new
					one cannot connect within a minute, the old one is put back.
				</p>
			</div>
		{/if}
		<Dialog.Footer>
			<Button variant="outline" onclick={() => (open = false)}>Close</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
