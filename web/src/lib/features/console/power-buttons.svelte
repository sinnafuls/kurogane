<script lang="ts">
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

	let { state, onPower, wide = false }: Props = $props();

	const live = $derived(state === 'running' || state === 'starting' || state === 'stopping');
	const size = $derived(wide ? 'h-11 flex-1 gap-[7px] text-[15px]' : 'gap-[7px]');
</script>

{#if live}
	<Button
		variant="secondary"
		class={size}
		disabled={!canPower(state, 'restart')}
		onclick={() => onPower('restart')}
	>
		<RotateCwIcon class="size-3.5 stroke-2" aria-hidden="true" />
		Restart
	</Button>
	<Button
		variant={wide ? 'secondary' : 'outline'}
		class={[size, !wide && 'min-w-19 bg-surface']}
		disabled={!canPower(state, 'stop')}
		onclick={() => onPower('stop')}
	>
		{#if wide}
			<SquareIcon class="size-3.5 stroke-2" aria-hidden="true" />
		{/if}
		Stop
	</Button>
{:else}
	<Button
		class={[size, !wide && 'min-w-19']}
		disabled={!canPower(state, 'start')}
		onclick={() => onPower('start')}
	>
		<PlayIcon class="size-3.5 stroke-2" aria-hidden="true" />
		Start
	</Button>
{/if}
