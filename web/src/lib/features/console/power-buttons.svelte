<script lang="ts">
	import { tick, untrack } from 'svelte';
	import PlayIcon from '@lucide/svelte/icons/play';
	import RotateCwIcon from '@lucide/svelte/icons/rotate-cw';
	import SquareIcon from '@lucide/svelte/icons/square';
	import { Button } from '#lib/components/ui/button/index.js';
	import type { ServerState } from '#lib/types/server.js';
	import { canPower } from './power.js';
	import type { PowerAction } from './types.js';

	interface Props {
		state: ServerState;
		onPower: (action: PowerAction) => void;
		/** Two wide buttons that share the row, as on a phone. */
		wide?: boolean;
	}

	let { state: current, onPower, wide = false }: Props = $props();

	const live = $derived(current === 'running' || current === 'starting' || current === 'stopping');
	const size = $derived(wide ? 'h-11 flex-1 gap-[7px] text-[15px]' : 'gap-[7px]');

	let group = $state<HTMLElement>();

	// Start takes the place of Restart and Stop, and the other way round. Keyboard focus
	// moves to the new buttons instead of falling back to the page.
	$effect.pre(() => {
		void live;
		untrack(() => {
			if (!group?.contains(document.activeElement)) return;
			void tick().then(() => {
				if (group?.contains(document.activeElement)) return;
				group?.querySelector<HTMLElement>('button')?.focus();
			});
		});
	});

	// Not `disabled`, which would drop the focus of whoever just pressed the button.
	function press(action: PowerAction) {
		if (canPower(current, action)) onPower(action);
	}
</script>

<div bind:this={group} class="contents">
	{#if live}
		<Button
			variant="secondary"
			class={size}
			aria-disabled={!canPower(current, 'restart')}
			onclick={() => press('restart')}
		>
			<RotateCwIcon class="size-4" aria-hidden="true" />
			Restart
		</Button>
		<Button
			variant={wide ? 'secondary' : 'outline'}
			class={[size, !wide && 'min-w-19 bg-surface']}
			aria-disabled={!canPower(current, 'stop')}
			onclick={() => press('stop')}
		>
			{#if wide}
				<SquareIcon class="size-4" aria-hidden="true" />
			{/if}
			Stop
		</Button>
	{:else}
		<Button
			class={[size, !wide && 'min-w-19']}
			aria-disabled={!canPower(current, 'start')}
			onclick={() => press('start')}
		>
			<PlayIcon class="size-4" aria-hidden="true" />
			Start
		</Button>
	{/if}
</div>
