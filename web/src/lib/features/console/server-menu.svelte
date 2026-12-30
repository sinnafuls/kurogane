<script lang="ts">
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { cn } from '#lib/utils.js';
	import { canPower, copyAddress, permitted } from './power.js';
	import type { ConsoleServer, PowerAction } from './types.js';

	interface Props {
		server: ConsoleServer;
		onPower: (action: PowerAction) => void;
		/** The item is shown only when this is given. */
		onDownload?: () => void;
		/** Opens the reinstall confirmation. The item also needs `server.canReinstall`. */
		onReinstall?: () => void;
		/** Opens the command palette. The item is shown only when this is given. */
		onSearch?: () => void;
		/** Opens the question before a member leaves. The item is shown only when this is given. */
		onLeave?: () => void;
		class?: string;
	}

	let {
		server,
		onPower,
		onDownload,
		onReinstall,
		onSearch,
		onLeave,
		class: className
	}: Props = $props();

	const reinstall = $derived(server.canReinstall === true && onReinstall !== undefined);
	const mayKill = $derived(permitted(server, 'kill'));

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
		{#if onSearch}
			<DropdownMenu.Item onSelect={() => onSearch?.()}>Search</DropdownMenu.Item>
		{/if}
		{#if reinstall || mayKill || onLeave}
			<DropdownMenu.Separator />
		{/if}
		{#if reinstall}
			<DropdownMenu.Item variant="destructive" onSelect={() => onReinstall?.()}>
				Reinstall
			</DropdownMenu.Item>
		{/if}
		{#if mayKill}
			<DropdownMenu.Item
				variant="destructive"
				disabled={!server.changing && !canPower(server.state, 'kill')}
				onSelect={() => (confirming = true)}
			>
				Kill
			</DropdownMenu.Item>
		{/if}
		{#if onLeave}
			<DropdownMenu.Item variant="destructive" onSelect={() => onLeave?.()}>
				Leave server
			</DropdownMenu.Item>
		{/if}
	</DropdownMenu.Content>
</DropdownMenu.Root>

<AlertDialog.Root bind:open={confirming}>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Kill {server.name}?</AlertDialog.Title>
			<AlertDialog.Description>
				The server stops at once, without saving. Anything not yet written to disk is lost.
				{#if server.changing}
					The change under way, {visibleText(server.changing)}, fails with it.
				{/if}
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<AlertDialog.Action variant="destructive" onclick={kill}>Kill server</AlertDialog.Action>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
