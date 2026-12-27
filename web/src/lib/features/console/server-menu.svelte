<script lang="ts">
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import { cn } from '#lib/utils.js';
	import { canPower, copyAddress } from './power.js';
	import type { ConsoleServer, PowerAction } from './types.js';

	interface Props {
		server: ConsoleServer;
		onPower: (action: PowerAction) => void;
		/** The item is shown only when this is given. */
		onDownload?: () => void;
		class?: string;
	}

	let { server, onPower, onDownload, class: className }: Props = $props();

	let confirming = $state(false);

	function kill() {
		confirming = false;
		onPower('kill');
	}
</script>

<DropdownMenu.Root>
	<DropdownMenu.Trigger
		aria-label="More actions"
		class={cn(buttonVariants({ variant: 'ghost', size: 'icon' }), 'text-text-secondary', className)}
	>
		<EllipsisIcon aria-hidden="true" />
	</DropdownMenu.Trigger>
	<DropdownMenu.Content align="end" class="min-w-44">
		<DropdownMenu.Item onSelect={() => void copyAddress(server.address)}>
			Copy address
		</DropdownMenu.Item>
		{#if onDownload}
			<DropdownMenu.Item onSelect={() => onDownload?.()}>Download log</DropdownMenu.Item>
		{/if}
		<DropdownMenu.Separator />
		<DropdownMenu.Item
			variant="destructive"
			disabled={!canPower(server.state, 'kill')}
			onSelect={() => (confirming = true)}
		>
			Kill
		</DropdownMenu.Item>
	</DropdownMenu.Content>
</DropdownMenu.Root>

<AlertDialog.Root bind:open={confirming}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Kill {server.name}?</AlertDialog.Title>
			<AlertDialog.Description>
				The server stops at once, without saving. Anything not yet written to disk is lost.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<AlertDialog.Action variant="destructive" onclick={kill}>Kill server</AlertDialog.Action>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
