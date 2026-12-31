<!-- The row under a console: one frame for each extension that has one. -->
<script lang="ts">
	import type { ExtensionSlot } from '#lib/api/extensions.js';
	import type { Permission } from '#lib/api/panel.js';
	import ExtensionFrame from './extension-frame.svelte';

	interface Props {
		serverId: string;
		slots: ExtensionSlot[];
		permissions: Permission[];
		/** In the console's own window, which has no padding around it. */
		windowed?: boolean;
	}

	let { serverId, slots, permissions, windowed = false }: Props = $props();

	const row = $derived(slots.filter((slot) => slot.slot === 'console.below'));
</script>

{#if row.length > 0}
	<div
		class={[
			'flex shrink-0 flex-col gap-2 not-has-[>:not([data-empty])]:contents',
			windowed ? 'border-t border-border px-4 py-2' : 'max-md:border-t max-md:px-4 max-md:py-2'
		]}
		data-testid="console-extensions"
	>
		<!-- A manifest may name one page twice. -->
		{#each row as slot, index (`${index} ${slot.page}`)}
			<ExtensionFrame
				page={slot.page}
				extension={slot.extension}
				name={slot.name}
				title={slot.title}
				place="console.below"
				{serverId}
				{permissions}
			/>
		{/each}
	</div>
{/if}
