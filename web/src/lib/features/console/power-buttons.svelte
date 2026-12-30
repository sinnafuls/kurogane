<script lang="ts">
	import { tick, untrack } from 'svelte';
	import PlayIcon from '@lucide/svelte/icons/play';
	import RotateCwIcon from '@lucide/svelte/icons/rotate-cw';
	import SquareIcon from '@lucide/svelte/icons/square';
	import { Button } from '#lib/components/ui/button/index.js';
	import type { ServerState } from '#lib/types/server.js';
	import { preferences } from '#lib/preferences.svelte.js';
	import { canPower } from './power.js';
	import PowerConfirm from './power-confirm.svelte';
	import type { PowerAction } from './types.js';

	interface Props {
		state: ServerState;
		/** The server's name. */
		name: string;
		onPower: (action: PowerAction) => void;
		/** The actions the viewer may use; the others have no button. Left out, all of them. */
		allowed?: PowerAction[];
		/** Two wide buttons that share the row, as on a phone. */
		wide?: boolean;
		/** A change under way holds the server. */
		held?: boolean;
	}

	let { state: current, name, onPower, allowed, wide = false, held = false }: Props = $props();

	const may = (action: PowerAction) => allowed?.includes(action) ?? true;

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

	const can = (action: PowerAction) => !held && canPower(current, action);

	// Not `disabled`, which would drop the focus of whoever just pressed the button.
	function press(action: PowerAction) {
		if (!can(action)) return;
		// Nobody is on a server that sleeps.
		if (preferences.confirmPower && live && (action === 'stop' || action === 'restart')) {
			asked = action;
			asking = true;
		} else onPower(action);
	}

	let asking = $state(false);
	let asked = $state<'stop' | 'restart'>('stop');
</script>

<div bind:this={group} class="contents">
	{#if live}
		{#if may('restart')}
			<Button
				variant="secondary"
				class={size}
				aria-disabled={!can('restart')}
				onclick={() => press('restart')}
			>
				<RotateCwIcon class="size-4" aria-hidden="true" />
				Restart
			</Button>
		{/if}
		{#if may('stop')}
			<Button
				variant={wide ? 'secondary' : 'outline'}
				class={[size, !wide && 'min-w-19 bg-surface']}
				aria-disabled={!can('stop')}
				onclick={() => press('stop')}
			>
				{#if wide}
					<SquareIcon class="size-4" aria-hidden="true" />
				{/if}
				Stop
			</Button>
		{/if}
	{:else if may('start')}
		<Button
			class={[size, !wide && 'min-w-19']}
			aria-disabled={!can('start')}
			onclick={() => press('start')}
		>
			<PlayIcon class="size-4" aria-hidden="true" />
			Start
		</Button>
	{/if}
	<!-- A sleeping server can also be made plainly offline. -->
	{#if current === 'asleep' && may('stop')}
		<Button
			variant={wide ? 'secondary' : 'outline'}
			class={[size, !wide && 'min-w-19 bg-surface']}
			onclick={() => press('stop')}
		>
			{#if wide}
				<SquareIcon class="size-4" aria-hidden="true" />
			{/if}
			Stop
		</Button>
	{/if}
</div>

<!-- The state may have changed while the question was open. -->
<PowerConfirm bind:open={asking} action={asked} {name} run={() => can(asked) && onPower(asked)} />
