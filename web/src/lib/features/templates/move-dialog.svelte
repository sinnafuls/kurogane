<!-- Puts a template in a group, or in none. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import type { Result, Template, TemplateGroup } from '#lib/api/panel.js';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';

	interface Props {
		open: boolean;
		/** It stays while the dialog closes, so that its text does not blank. */
		template: Template | undefined;
		groups: TemplateGroup[];
		move: (id: string, groupId: string | null) => Promise<Result<unknown>>;
		/** Called once it is moved. */
		onMoved: () => void | Promise<void>;
		/** Where focus goes afterwards, since what opened the dialog may be gone. */
		focusAfter?: () => HTMLElement | null;
	}

	let { open = $bindable(false), template, groups, move, onMoved, focusAfter }: Props = $props();

	const uid = $props.id();

	/** The group's ID, or nothing for none. */
	let chosen = $state('');
	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let done = false;

	const options = $derived([
		...groups.map((group) => ({ id: group.id, name: group.name })),
		{ id: '', name: 'No group' }
	]);

	$effect(() => {
		if (!open) return;
		untrack(() => {
			chosen = template?.group_id ?? '';
			pending = false;
			message = '';
			done = false;
		});
	});

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending || !template) return;
		pending = true;
		message = '';
		const result = await move(template.id, chosen || null);
		if (result.ok) await onMoved();
		pending = false;
		if (!open) return;
		if (result.ok) {
			done = true;
			open = false;
			return;
		}
		message = result.fields.group_id ?? result.message;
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
	<Dialog.Content onCloseAutoFocus={closed}>
		<Dialog.Header>
			<Dialog.Title class="wrap-anywhere">
				Move {visibleText(template?.name ?? '')} to a group
			</Dialog.Title>
			<Dialog.Description>
				Only where it is listed changes. Its versions and servers stay as they are.
			</Dialog.Description>
		</Dialog.Header>
		<form class="flex flex-col gap-4" onsubmit={submit}>
			<fieldset class="flex max-h-[45dvh] flex-col gap-1 overflow-y-auto">
				<legend class="sr-only">Group</legend>
				{#each options as option (option.id)}
					<label
						class="flex min-h-9 cursor-pointer items-center gap-2.5 rounded-lg border border-border px-3 py-1.5 has-checked:border-copper has-checked:bg-selected pointer-coarse:min-h-11"
					>
						<input
							type="radio"
							class="accent-copper"
							name="{uid}-group"
							value={option.id}
							bind:group={chosen}
						/>
						<span class="min-w-0 wrap-anywhere"><UntrustedText text={option.name} /></span>
					</label>
				{/each}
			</fieldset>
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}
			<Dialog.Footer>
				<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
				<Button type="submit" loading={pending}>Move</Button>
			</Dialog.Footer>
		</form>
	</Dialog.Content>
</Dialog.Root>
