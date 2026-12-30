<!-- The question before a stop or a restart, for those who asked for it on their account page. -->
<script lang="ts">
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';

	interface Props {
		open: boolean;
		action: 'stop' | 'restart';
		/** The server's name. */
		name: string;
		run: () => void;
	}

	let { open = $bindable(false), action, name, run }: Props = $props();

	const verb = $derived(action === 'stop' ? 'Stop' : 'Restart');

	function go() {
		open = false;
		run();
	}
</script>

<AlertDialog.Root bind:open>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title class="wrap-anywhere">{verb} {visibleText(name)}?</AlertDialog.Title>
			<AlertDialog.Description>
				{action === 'stop'
					? 'Players on it are disconnected.'
					: 'Players on it are disconnected while it restarts.'}
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<AlertDialog.Action onclick={go}>{verb} server</AlertDialog.Action>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
