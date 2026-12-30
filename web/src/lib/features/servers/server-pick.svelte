<!-- The box that selects one server of the list for actions on several. -->
<script lang="ts">
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import type { Selection, ServerSummary } from './types.js';

	let { server, selection }: { server: ServerSummary; selection: Selection } = $props();
</script>

<label class="flex shrink-0 cursor-pointer items-center justify-center pointer-coarse:size-11">
	<Checkbox
		aria-label="Select {server.name}"
		bind:checked={() => selection.ids.has(server.id), (on) => selection.set(server.id, on === true)}
	/>
</label>
