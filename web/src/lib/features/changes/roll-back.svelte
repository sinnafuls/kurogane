<!-- The button that undoes a change, and the question before it does. -->
<script lang="ts">
	import { rollBackChange, type Change } from '#lib/api/changes.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { stamp } from '#lib/features/audit/describe.js';
	import { heardChange } from './state.svelte.js';
	import { rollBackEnds } from './words.js';

	let { serverId, change }: { serverId: string; change: Change } = $props();

	let open = $state(false);
	const title = $derived(visibleText(change.title));
	const until = $derived(
		change.finished_at ? stamp(rollBackEnds(change.finished_at), Date.now()) : undefined
	);

	async function run() {
		const result = await rollBackChange(serverId, change.id);
		if (result.ok) heardChange(serverId, result.data);
		return result;
	}
</script>

<Button variant="secondary" onclick={() => (open = true)}>
	Roll back<span class="sr-only"> {title}</span>
</Button>

<ConfirmDialog
	bind:open
	title="Roll back {title}?"
	description="The server is stopped, its backup from before this change is restored and its settings are put back. Everything that happened since that backup is lost. This is possible until the next change{until
		? `, and until ${until} at the latest`
		: ''}."
	action="Roll back"
	{run}
/>
