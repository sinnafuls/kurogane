<!-- The server header of wide screens. Phones use server-header-mobile in the shell's top bar. -->
<script lang="ts">
	import CheckIcon from '@lucide/svelte/icons/check';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import { onDestroy } from 'svelte';
	import ElementTile from '#lib/components/app/element-tile.svelte';
	import StatusPill from '#lib/components/app/status-pill.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import PowerButtons from './power-buttons.svelte';
	import { copyAddress } from './power.js';
	import ServerMenu from './server-menu.svelte';
	import type { ConsoleServer, PowerAction } from './types.js';

	interface Props {
		server: ConsoleServer;
		onPower: (action: PowerAction) => void;
		onReinstall?: () => void;
		onLeave?: () => void;
	}

	let { server, onPower, onReinstall, onLeave }: Props = $props();

	let copied = $state(false);
	let timer: ReturnType<typeof setTimeout> | undefined;
	onDestroy(() => clearTimeout(timer));

	async function copy() {
		await copyAddress(server.address);
		copied = true;
		clearTimeout(timer);
		timer = setTimeout(() => (copied = false), 1500);
	}
</script>

<div
	class="hidden flex-wrap items-center justify-between gap-4 border-b border-border px-6 py-4 md:flex"
>
	<div class="flex min-w-0 items-center gap-3.5">
		<ElementTile symbol={server.symbol} size={44} />
		<div class="flex min-w-0 flex-col gap-[3px]">
			<div class="flex flex-wrap items-center gap-x-3 gap-y-1.5">
				<h1 class="truncate text-lg leading-6 font-semibold tracking-[-0.02em]">{server.name}</h1>
				<StatusPill state={server.state} />
			</div>
			<div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px] text-text-secondary">
				<span class="inline-flex items-center gap-0.5">
					<span class="font-mono text-xs" data-private>{server.address}</span>
					<Button
						variant="ghost"
						size="icon-xs"
						class="text-text-secondary"
						aria-label="Copy address"
						onclick={copy}
					>
						{#if copied}
							<CheckIcon class="size-3.5" aria-hidden="true" />
						{:else}
							<CopyIcon class="size-3.5" aria-hidden="true" />
						{/if}
					</Button>
				</span>
				<span>{server.template}</span>
				<span>{server.node}</span>
			</div>
		</div>
	</div>
	<div class="flex gap-2">
		<PowerButtons
			state={server.state}
			name={server.name}
			allowed={server.allowed}
			held={server.changing !== undefined}
			{onPower}
		/>
		<ServerMenu {server} {onPower} {onReinstall} {onLeave} />
	</div>
</div>
