<!-- Whether a one-time link goes out by email. Only where the panel can send it. -->
<script lang="ts">
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';

	let { checked = $bindable(true) }: { checked?: boolean } = $props();

	const uid = $props.id();
</script>

<div class="flex items-center gap-2 pointer-coarse:min-h-11">
	<Checkbox id={uid} bind:checked />
	<label for={uid} class="text-[13px]">Send the link by email</label>
</div>
