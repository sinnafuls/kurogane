<!-- Asks before something is done to a node, and shows the panel's answer if it refuses. -->
<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import type { Result } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';

	interface Props {
		open: boolean;
		title: string;
		/** The word on the button that goes ahead. */
		action: string;
		run: () => Promise<Result<unknown>>;
		/**
		 * Where focus goes once it is done, when what opened the dialog is no longer there.
		 * Left out, focus returns to what opened it.
		 */
		focusAfter?: () => HTMLElement | null;
		children: Snippet;
	}

	let { open = $bindable(false), title, action, run, focusAfter, children }: Props = $props();

	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let done = false;

	$effect(() => {
		if (!open) return;
		untrack(() => {
			pending = false;
			message = '';
			done = false;
		});
	});

	async function go() {
		if (pending) return;
		pending = true;
		message = '';
		const result = await run();
		pending = false;
		if (!open) return;
		if (result.ok) {
			done = true;
			open = false;
			return;
		}
		message = result.message;
		attempt += 1;
	}

	function closed(event: Event) {
		const target = done ? focusAfter?.() : undefined;
		if (!target) return;
		event.preventDefault();
		target.focus();
	}
</script>

<AlertDialog.Root bind:open>
	<AlertDialog.Content onCloseAutoFocus={closed}>
		<AlertDialog.Header>
			<AlertDialog.Title>{title}</AlertDialog.Title>
			<AlertDialog.Description>{@render children()}</AlertDialog.Description>
		</AlertDialog.Header>
		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" loading={pending} onclick={go}>{action}</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
