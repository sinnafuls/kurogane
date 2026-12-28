<!-- Asks for a name or a path, and shows the panel's answer if it refuses. -->
<script lang="ts" module>
	import type { Result } from '#lib/api/panel.js';

	export interface Question {
		title: string;
		description?: string;
		label: string;
		value: string;
		action: string;
		/** What is wrong with the value, checked before anything is sent. */
		check: (value: string) => string | undefined;
		run: (value: string) => Promise<Result<unknown>>;
		/** True when a successful run removes the button that asked. */
		removesOpener?: boolean;
	}
</script>

<script lang="ts">
	import { tick, untrack } from 'svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { focusList } from './focus.js';

	let { question = $bindable() }: { question: Question | undefined } = $props();

	const uid = $props.id();

	let value = $state('');
	let pending = $state(false);
	let fieldError = $state('');
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let input = $state<HTMLInputElement | null>(null);

	$effect(() => {
		const asked = question;
		untrack(() => {
			value = asked?.value ?? '';
			pending = false;
			fieldError = '';
			message = '';
		});
	});

	let removed = false;

	async function wrong(text: string) {
		fieldError = text;
		attempt += 1;
		await tick();
		input?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		const asked = question;
		if (!asked || pending) return;
		message = '';
		const problem = asked.check(value);
		if (problem) return wrong(problem);
		fieldError = '';
		pending = true;
		const result = await asked.run(value);
		pending = false;
		if (question !== asked) return;
		if (result.ok) {
			removed = asked.removesOpener ?? false;
			question = undefined;
		} else if (result.code === 'file_exists')
			await wrong('Something with that name is already there.');
		// What the panel says about the typed value, such as a folder moved into itself.
		else if (result.fields.to ?? result.fields.destination) {
			await wrong(result.fields.to ?? result.fields.destination);
		} else {
			message = result.message;
			attempt += 1;
		}
	}
</script>

<Dialog.Root
	open={question !== undefined}
	onOpenChange={(open) => {
		if (!open) question = undefined;
	}}
>
	<Dialog.Content
		onCloseAutoFocus={(event) => {
			if (removed) focusList(event);
			removed = false;
		}}
	>
		<Dialog.Header>
			<Dialog.Title>{question?.title}</Dialog.Title>
			<Dialog.Description class={question?.description ? 'wrap-anywhere' : 'sr-only'}>
				{question?.description ?? question?.label}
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
				<Field.Label for="{uid}-value">{question?.label}</Field.Label>
				<Input
					bind:ref={input}
					bind:value
					id="{uid}-value"
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					class="font-mono"
					aria-invalid={fieldError ? 'true' : undefined}
					aria-describedby={fieldError ? `${uid}-error` : undefined}
				/>
				{#if fieldError}
					{#key attempt}
						<Field.Error id="{uid}-error">{fieldError}</Field.Error>
					{/key}
				{/if}
			</Field.Field>
			<Dialog.Footer>
				<Button variant="outline" onclick={() => (question = undefined)}>Cancel</Button>
				<Button type="submit" loading={pending}>{question?.action}</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
