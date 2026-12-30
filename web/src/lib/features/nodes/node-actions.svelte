<script lang="ts">
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import type { Node } from '#lib/api/panel.js';
	import { buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';

	export type NodeAction = 'edit' | 'ports' | 'update' | 'token' | 'revoke' | 'delete';

	interface Props {
		node: Node;
		onAction: (node: Node, action: NodeAction) => void;
	}

	let { node, onAction }: Props = $props();

	// A node that is not enrolled has nothing to revoke; an enrolled one cannot get a token.
	const enrolled = $derived(node.state !== 'pending');
</script>

<DropdownMenu.Root>
	<DropdownMenu.Trigger
		aria-label="Actions for {node.name}"
		class={[buttonVariants({ variant: 'ghost', size: 'icon' }), 'text-text-secondary']}
	>
		<EllipsisIcon aria-hidden="true" />
	</DropdownMenu.Trigger>
	<DropdownMenu.Content align="end" class="min-w-40">
		<DropdownMenu.Item onSelect={() => onAction(node, 'edit')}>Edit</DropdownMenu.Item>
		<DropdownMenu.Item onSelect={() => onAction(node, 'ports')}>Ports</DropdownMenu.Item>
		{#if enrolled}
			<DropdownMenu.Item onSelect={() => onAction(node, 'update')}>Update</DropdownMenu.Item>
		{:else}
			<DropdownMenu.Item onSelect={() => onAction(node, 'token')}>New token</DropdownMenu.Item>
		{/if}
		<DropdownMenu.Separator />
		{#if enrolled}
			<DropdownMenu.Item variant="destructive" onSelect={() => onAction(node, 'revoke')}>
				Revoke
			</DropdownMenu.Item>
		{/if}
		<DropdownMenu.Item variant="destructive" onSelect={() => onAction(node, 'delete')}>
			Delete
		</DropdownMenu.Item>
	</DropdownMenu.Content>
</DropdownMenu.Root>
