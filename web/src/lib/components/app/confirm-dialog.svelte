<!-- Asks before something that cannot be taken back, and says so when the panel refuses it. -->
<script lang="ts">
	import { untrack, type Snippet } from 'svelte';
	import type { Result } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';

	interface Props {
		open: boolean;
		title: string;
		/** What happens, in a sentence or two. `children` replaces it where text is not enough. */
		description?: string;
		children?: Snippet;
		/** What the button that goes ahead says. */
		action: string;
		run: () => Promise<Result<unknown>>;
		/** The message for a refusal, where the panel's own is not the clearest. */
		explain?: (failure: Extract<Result<unknown>, { ok: false }>) => string;
		onDone?: () => void;
		/** Where focus goes afterwards, when what opened the dialog is gone. */
		focusAfter?: () => HTMLElement | null | undefined;
	}

	let {
		open = $bindable(false),
		title,
		description,
		children,
		action,
		run,
		explain,
		onDone,
		focusAfter
	}: Props = $props();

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
			onDone?.();
			return;
		}
		message = explain?.(result) ?? result.message;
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
			<AlertDialog.Title class="wrap-anywhere">{title}</AlertDialog.Title>
			<AlertDialog.Description>
				{#if children}{@render children()}{:else}{description}{/if}
			</AlertDialog.Description>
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
