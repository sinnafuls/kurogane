<!--
	Asks before a template is deleted. One that servers use cannot be, which is said instead of
	asked.
-->
<script lang="ts">
	import { untrack } from 'svelte';
	import type { Result, Template } from '#lib/api/panel.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { plural } from './api.js';

	interface Props {
		open: boolean;
		/** It stays while the dialog closes, so that its text does not blank. */
		template: Template | undefined;
		remove: (template: Template) => Promise<Result<unknown>>;
		/** Where focus goes afterwards, since what opened the dialog is gone. */
		focusAfter?: () => HTMLElement | null;
	}

	let { open = $bindable(false), template, remove, focusAfter }: Props = $props();

	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let done = false;

	const name = $derived(visibleText(template?.name ?? ''));
	const inUse = $derived((template?.servers ?? 0) > 0);

	$effect(() => {
		if (!open) return;
		untrack(() => {
			pending = false;
			message = '';
			done = false;
		});
	});

	async function go() {
		if (pending || !template) return;
		pending = true;
		message = '';
		const result = await remove(template);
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
		{#if inUse && template}
			<AlertDialog.Header>
				<AlertDialog.Title class="wrap-anywhere">{name} is in use</AlertDialog.Title>
				<AlertDialog.Description>
					{plural(template.servers, 'server')}
					{template.servers === 1 ? 'uses' : 'use'} this template, so it cannot be deleted. Delete
					{template.servers === 1 ? 'that server' : 'those servers'} first.
				</AlertDialog.Description>
			</AlertDialog.Header>
			<AlertDialog.Footer>
				<AlertDialog.Cancel>Close</AlertDialog.Cancel>
			</AlertDialog.Footer>
		{:else}
			<AlertDialog.Header>
				<AlertDialog.Title class="wrap-anywhere">Delete {name}?</AlertDialog.Title>
				<AlertDialog.Description>
					Every version of the template is removed. This cannot be undone.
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
				<Button variant="destructive" loading={pending} onclick={go}>Delete template</Button>
			</AlertDialog.Footer>
		{/if}
	</AlertDialog.Content>
</AlertDialog.Root>
