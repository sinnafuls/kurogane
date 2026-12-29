<!--
	A dialog with a form. It says why the panel refused, puts the panel's messages beside the
	fields through `errors`, and stays open until the answer is a yes.
-->
<script lang="ts">
	import { tick, untrack, type Snippet } from 'svelte';
	import type { Result } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';

	interface Props {
		open: boolean;
		title: string;
		description?: string;
		/** What the button that sends says. */
		action: string;
		destructive?: boolean;
		/** Why it cannot be sent now. */
		blocked?: string;
		errors?: Record<string, string>;
		/** Sends the form. Undefined when `errors` already says what is wrong with it. */
		submit: () => Promise<Result<unknown> | undefined>;
		/** Where focus goes afterwards, when what opened the dialog is gone. */
		focusAfter?: () => HTMLElement | null | undefined;
		class?: string;
		children?: Snippet;
	}

	let {
		open = $bindable(false),
		title,
		description,
		action,
		destructive = false,
		blocked,
		errors = $bindable({}),
		submit,
		focusAfter,
		class: className = 'sm:max-w-[480px]',
		children
	}: Props = $props();

	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let form = $state<HTMLFormElement | null>(null);
	let done = false;

	$effect(() => {
		if (!open) return;
		untrack(() => {
			pending = false;
			message = '';
			errors = {};
			done = false;
		});
	});

	async function send(event: SubmitEvent) {
		event.preventDefault();
		if (pending || blocked) return;
		message = '';
		errors = {};
		pending = true;
		const result = await submit();
		pending = false;
		if (!open) return;
		if (result?.ok) {
			done = true;
			open = false;
			return;
		}
		if (result) errors = result.fields;
		await tick();
		const wrong = form?.querySelector<HTMLElement>('[aria-invalid="true"]');
		wrong?.focus();
		// A refusal that no field on the screen explains is said above them.
		if (result && !wrong) message = Object.values(result.fields)[0] ?? result.message;
		attempt += 1;
	}

	function closed(event: Event) {
		const target = done ? focusAfter?.() : undefined;
		if (!target) return;
		event.preventDefault();
		target.focus();
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] overflow-y-auto {className}"
		onCloseAutoFocus={closed}
	>
		<Dialog.Header>
			<Dialog.Title class="pr-8 wrap-anywhere">{title}</Dialog.Title>
			{#if description}
				<Dialog.Description class="wrap-anywhere">{description}</Dialog.Description>
			{/if}
		</Dialog.Header>

		<form bind:this={form} novalidate onsubmit={send} class="flex min-w-0 flex-col gap-4">
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}
			{@render children?.()}
			{#if blocked}
				<p class="text-[13px] text-warning">{blocked}</p>
			{/if}
			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button
					type="submit"
					variant={destructive ? 'destructive' : 'default'}
					loading={pending}
					disabled={Boolean(blocked)}
				>
					{action}
				</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
