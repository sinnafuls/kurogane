<script lang="ts">
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import { buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import PowerConfirm from '#lib/features/console/power-confirm.svelte';
	import { preferences } from '#lib/preferences.svelte.js';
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

	let asking = $state(false);
	let asked = $state<'stop' | 'restart'>('stop');

	function press(action: PowerAction) {
		// Nobody is on a server that sleeps.
		if (preferences.confirmPower && action !== 'start' && server.state !== 'asleep') {
			asked = action;
			asking = true;
		} else onPower?.(server, action);
	}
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
				<DropdownMenu.Item onSelect={() => press(action)}>
					{labels[action]}
				</DropdownMenu.Item>
			{/each}
		{/if}
	</DropdownMenu.Content>
</DropdownMenu.Root>

<PowerConfirm
	bind:open={asking}
	action={asked}
	name={server.name}
	run={() => power.includes(asked) && onPower?.(server, asked)}
/>
