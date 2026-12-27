<!-- Asks for the server's name before its install script is run again. -->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import type { Result } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props {
		open: boolean;
		/** The server's name, which has to be typed. */
		name: string;
		reinstall: (name: string) => Promise<Result<unknown>>;
	}

	let { open = $bindable(false), name, reinstall }: Props = $props();

	const uid = $props.id();

	let typed = $state('');
	let pending = $state(false);
	let fieldError = $state('');
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let input = $state<HTMLInputElement | null>(null);

	$effect(() => {
		if (!open) return;
		untrack(() => {
			typed = '';
			pending = false;
			fieldError = '';
			message = '';
		});
	});

	async function wrongName(text: string) {
		fieldError = text;
		attempt += 1;
		await tick();
		input?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		message = '';

		const given = typed.trim();
		if (given !== name) {
			await wrongName(
				given ? 'That is not the name of this server.' : 'Type the name of the server.'
			);
			return;
		}

		fieldError = '';
		pending = true;
		const result = await reinstall(given);
		pending = false;
		if (!open) return;
		if (result.ok) open = false;
		else if (result.fields.name) await wrongName(result.fields.name);
		else {
			message = result.message;
			attempt += 1;
		}
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content>
		<Dialog.Header>
			<Dialog.Title>Reinstall {name}?</Dialog.Title>
			<Dialog.Description>
				The template's install script runs again and can replace files in the server's directory.
				The server cannot be started until it has finished.
			</Dialog.Description>
		</Dialog.Header>

		<form novalidate onsubmit={submit} class="flex flex-col gap-4">
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}

			<Field.Field>
				<Field.Label for="{uid}-name">
					<span>Type <span class="font-mono wrap-anywhere">{name}</span> to confirm</span>
				</Field.Label>
				<Input
					bind:ref={input}
					bind:value={typed}
					id="{uid}-name"
					name="name"
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					class="font-mono"
					aria-required="true"
					aria-invalid={fieldError ? 'true' : undefined}
					aria-describedby={fieldError ? `${uid}-name-error` : undefined}
				/>
				{#if fieldError}
					{#key attempt}
						<Field.Error id="{uid}-name-error">{fieldError}</Field.Error>
					{/key}
				{/if}
			</Field.Field>

			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button type="submit" variant="destructive" loading={pending}>Reinstall</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
