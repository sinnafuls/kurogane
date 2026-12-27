<script lang="ts">
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import { buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import { powerActions } from './helpers.js';
	import type { PowerAction, ServerSummary } from './types.js';

	interface Props {
		server: ServerSummary;
		href: string;
		/** Power items are shown only when this is given. */
		onPower?: (server: ServerSummary, action: PowerAction) => void;
	}

	let { server, href, onPower }: Props = $props();

	const labels: Record<PowerAction, string> = { start: 'Start', restart: 'Restart', stop: 'Stop' };
	const power = $derived(
		onPower
			? powerActions(server.state).filter((action) => server.allowed?.includes(action) ?? true)
			: []
	);
</script>

<DropdownMenu.Root>
	<DropdownMenu.Trigger
		aria-label="Actions for {server.name}"
		class={[buttonVariants({ variant: 'ghost', size: 'icon' }), 'text-text-secondary']}
	>
		<EllipsisIcon aria-hidden="true" />
	</DropdownMenu.Trigger>
	<DropdownMenu.Content align="end" class="min-w-40">
		<DropdownMenu.Item>
			{#snippet child({ props })}
				<a {...props} {href}>Open console</a>
			{/snippet}
		</DropdownMenu.Item>
		{#if power.length > 0}
			<DropdownMenu.Separator />
			{#each power as action (action)}
				<DropdownMenu.Item onSelect={() => onPower?.(server, action)}>
					{labels[action]}
				</DropdownMenu.Item>
			{/each}
		{/if}
	</DropdownMenu.Content>
</DropdownMenu.Root>
