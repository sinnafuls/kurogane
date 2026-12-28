<!--
	The warning an admin has to read before a template's install script may run as root. It is
	confirmed by typing the word, so that it cannot be clicked through.
-->
<script lang="ts">
	import TriangleAlertIcon from '@lucide/svelte/icons/triangle-exclamation-point';
	import { tick, untrack } from 'svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props {
		open: boolean;
		/** The word on the button, which says what follows: the switch, or the saving. */
		action?: string;
		onConfirm: () => void;
	}

	let { open = $bindable(false), action = 'Allow root', onConfirm }: Props = $props();

	const uid = $props.id();
	const WORD = 'root';

	let typed = $state('');
	let fieldError = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let input = $state<HTMLInputElement | null>(null);

	$effect(() => {
		if (!open) return;
		untrack(() => {
			typed = '';
			fieldError = '';
		});
	});

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (typed.trim() !== WORD) {
			fieldError = `Type ${WORD} to allow it.`;
			attempt += 1;
			await tick();
			input?.focus();
			return;
		}
		open = false;
		onConfirm();
	}
</script>

<Dialog.Root bind:open>
	<Dialog.Content>
		<Dialog.Header>
			<Dialog.Title>Run the install script as root?</Dialog.Title>
			<Dialog.Description>
				Read the script first. Allow this only for a script you would run on your own machine.
			</Dialog.Description>
		</Dialog.Header>

		<ul
			class="flex flex-col gap-2.5 rounded-lg border border-warning/24 bg-warning/8 p-3.5 text-[13px] leading-5"
		>
			<li class="flex gap-2.5">
				<TriangleAlertIcon class="mt-0.5 size-4 shrink-0 text-warning" aria-hidden="true" />
				<span>The script gets root inside its container for as long as the install runs.</span>
			</li>
			<li class="flex gap-2.5">
				<TriangleAlertIcon class="mt-0.5 size-4 shrink-0 text-warning" aria-hidden="true" />
				<span>
					It is code from a stranger. As root it can do more harm to the server's files, and to the
					node if the container has a weakness.
				</span>
			</li>
			<li class="flex gap-2.5 text-text-secondary">
				<span class="size-4 shrink-0" aria-hidden="true"></span>
				<span>The server itself never runs as root, whatever is chosen here.</span>
			</li>
		</ul>

		<form novalidate onsubmit={submit} class="flex flex-col gap-4">
			<Field.Field>
				<Field.Label for="{uid}-word">
					<span>Type <span class="font-mono">{WORD}</span> to confirm</span>
				</Field.Label>
				<Input
					bind:ref={input}
					bind:value={typed}
					id="{uid}-word"
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					class="font-mono"
					aria-required="true"
					aria-invalid={fieldError ? 'true' : undefined}
					aria-describedby={fieldError ? `${uid}-word-error` : undefined}
				/>
				{#if fieldError}
					{#key attempt}
						<Field.Error id="{uid}-word-error">{fieldError}</Field.Error>
					{/key}
				{/if}
			</Field.Field>

			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button type="submit" variant="destructive">{action}</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
