<!--
	Where the groups templates are sorted into are made, renamed, ordered and deleted. Names are
	whatever an admin typed, so they are shown as untrusted text.
-->
<script lang="ts">
	import ArrowDownIcon from '@lucide/svelte/icons/arrow-down';
	import ArrowUpIcon from '@lucide/svelte/icons/arrow-up';
	import { tick, untrack } from 'svelte';
	import type { Failure, Result, TemplateGroup } from '#lib/api/panel.js';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { plural, type TemplatesApi } from './api.js';

	interface Props {
		open: boolean;
		groups: TemplateGroup[];
		api: TemplatesApi;
		/** Called after every change, and after one that failed, to load the list again. */
		onChanged: () => void | Promise<void>;
		/** Called with every answer that is not a success, such as a session that has ended. */
		onFailure?: (failure: Failure) => void;
	}

	let { open = $bindable(false), groups, api, onChanged, onFailure }: Props = $props();

	const uid = $props.id();

	let added = $state('');
	/** The group being renamed, and what its name field holds. */
	let editing = $state('');
	let renamed = $state('');
	let pending = $state(false);
	/** Where the message belongs: the new name, the renamed one, or the dialog. */
	let wrong = $state<{ at: 'add' | 'rename' | 'list'; text: string }>();
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	/** Said to a screen reader after a change that moves or removes something. */
	let said = $state('');

	let deleting = $state.raw<TemplateGroup>();
	let confirming = $state(false);
	let addInput = $state<HTMLInputElement | null>(null);

	$effect(() => {
		if (!open) return;
		untrack(() => {
			added = '';
			editing = '';
			wrong = undefined;
			said = '';
		});
	});

	const element = (id: string) => document.getElementById(`${uid}-${id}`);

	/** Runs one change at a time, then loads the groups again. */
	async function change<T>(at: 'add' | 'rename' | 'list', run: () => Promise<Result<T>>) {
		if (pending) return false;
		pending = true;
		wrong = undefined;
		const result = await run();
		if (!result.ok) {
			onFailure?.(result);
			wrong = { at, text: result.fields.name ?? result.message };
			attempt += 1;
		}
		await onChanged();
		pending = false;
		await tick();
		return result.ok;
	}

	async function add(event: SubmitEvent) {
		event.preventDefault();
		const name = added.trim();
		if (!name) {
			wrong = { at: 'add', text: 'Enter a name.' };
			attempt += 1;
		} else if (await change('add', () => api.createGroup(name))) {
			said = `${visibleText(name)} added`;
			added = '';
		}
		addInput?.focus();
	}

	async function edit(group: TemplateGroup) {
		editing = group.id;
		renamed = group.name;
		wrong = undefined;
		await tick();
		element('rename')?.focus();
	}

	async function stopEditing(id: string) {
		editing = '';
		wrong = undefined;
		await tick();
		element(`rename-${id}`)?.focus();
	}

	async function rename(event: SubmitEvent, id: string) {
		event.preventDefault();
		const name = renamed.trim();
		if (!name) {
			wrong = { at: 'rename', text: 'Enter a name.' };
			attempt += 1;
		} else if (await change('rename', () => api.renameGroup(id, name))) {
			await stopEditing(id);
			return;
		}
		element('rename')?.focus();
	}

	async function move(group: TemplateGroup, by: -1 | 1) {
		const ids = groups.map((item) => item.id);
		const from = ids.indexOf(group.id);
		const to = from + by;
		if (from < 0 || to < 0 || to >= ids.length) return;
		[ids[from], ids[to]] = [ids[to], ids[from]];
		if (await change('list', () => api.orderGroups(ids))) {
			said = `${visibleText(group.name)} is now ${to + 1} of ${ids.length}`;
		}
		// Focus stays on the group. At an end, the button that was pressed can do no more.
		const way = to === 0 ? 'down' : to === ids.length - 1 ? 'up' : by < 0 ? 'up' : 'down';
		element(`${way}-${group.id}`)?.focus();
	}

	function ask(group: TemplateGroup) {
		deleting = group;
		confirming = true;
	}

	async function remove() {
		const group = deleting;
		if (!group) return;
		if (await change('list', () => api.removeGroup(group.id))) {
			said = `${visibleText(group.name)} deleted`;
		}
		confirming = false;
	}
</script>

{#snippet problem(at: 'add' | 'rename')}
	{#if wrong?.at === at}
		{#key attempt}
			<Field.Error id="{uid}-{at}-error">{wrong.text}</Field.Error>
		{/key}
	{/if}
{/snippet}

<Dialog.Root bind:open>
	<Dialog.Content>
		<Dialog.Header>
			<Dialog.Title>Template groups</Dialog.Title>
			<Dialog.Description>
				New server asks for a group first, in this order, and then for a template in it.
			</Dialog.Description>
		</Dialog.Header>

		<span class="sr-only" role="status">{said}</span>

		{#if wrong?.at === 'list'}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">{wrong.text}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}

		{#if groups.length === 0}
			<p class="text-[13px] text-text-secondary">There are no groups.</p>
		{:else}
			<ol class="flex max-h-[45dvh] flex-col overflow-y-auto" aria-label="Groups">
				{#each groups as group, index (group.id)}
					<li class="border-b border-border py-2 last:border-0">
						{#if editing === group.id}
							<form class="flex flex-col gap-2 p-1" onsubmit={(event) => rename(event, group.id)}>
								<Field.Field>
									<Field.Label for="{uid}-rename">
										<span class="wrap-anywhere">New name for {visibleText(group.name)}</span>
									</Field.Label>
									<Input
										bind:value={renamed}
										id="{uid}-rename"
										maxlength={40}
										autocomplete="off"
										aria-invalid={wrong?.at === 'rename' ? 'true' : undefined}
										aria-describedby={wrong?.at === 'rename' ? `${uid}-rename-error` : undefined}
									/>
									{@render problem('rename')}
								</Field.Field>
								<div class="flex justify-end gap-2">
									<Button variant="outline" onclick={() => stopEditing(group.id)}>Cancel</Button>
									<Button type="submit" loading={pending}>Save name</Button>
								</div>
							</form>
						{:else}
							<div class="flex flex-wrap items-center justify-between gap-2">
								<span class="flex min-w-0 flex-[1_1_140px] flex-col">
									<span class="font-medium wrap-anywhere"><UntrustedText text={group.name} /></span>
									<span class="text-xs leading-4 text-text-secondary">
										{plural(group.templates, 'template')}
									</span>
								</span>
								<span class="flex gap-1">
									<Button
										id="{uid}-up-{group.id}"
										variant="ghost"
										size="icon"
										disabled={index === 0}
										aria-label="Move {visibleText(group.name)} up"
										onclick={() => move(group, -1)}
									>
										<ArrowUpIcon aria-hidden="true" />
									</Button>
									<Button
										id="{uid}-down-{group.id}"
										variant="ghost"
										size="icon"
										disabled={index === groups.length - 1}
										aria-label="Move {visibleText(group.name)} down"
										onclick={() => move(group, 1)}
									>
										<ArrowDownIcon aria-hidden="true" />
									</Button>
									<Button
										id="{uid}-rename-{group.id}"
										variant="secondary"
										onclick={() => edit(group)}
									>
										Rename <span class="sr-only">{visibleText(group.name)}</span>
									</Button>
									<Button id="{uid}-delete-{group.id}" variant="ghost" onclick={() => ask(group)}>
										Delete <span class="sr-only">{visibleText(group.name)}</span>
									</Button>
								</span>
							</div>
						{/if}
					</li>
				{/each}
			</ol>
		{/if}

		<form class="flex flex-col gap-2" novalidate onsubmit={add}>
			<Field.Field>
				<Field.Label for="{uid}-add">New group</Field.Label>
				<div class="flex gap-2">
					<Input
						bind:ref={addInput}
						bind:value={added}
						oninput={() => {
							if (wrong?.at === 'add') wrong = undefined;
						}}
						id="{uid}-add"
						maxlength={40}
						autocomplete="off"
						placeholder="Discord bots"
						aria-invalid={wrong?.at === 'add' ? 'true' : undefined}
						aria-describedby={wrong?.at === 'add' ? `${uid}-add-error` : undefined}
					/>
					<Button type="submit" variant="secondary">Add group</Button>
				</div>
				{@render problem('add')}
			</Field.Field>
		</form>

		<Dialog.Footer>
			<Button variant="outline" onclick={() => (open = false)}>Done</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>

<AlertDialog.Root bind:open={confirming}>
	<AlertDialog.Content
		onCloseAutoFocus={(event) => {
			event.preventDefault();
			// Back to the button that asked, or to the new name's field once the group is gone.
			(element(`delete-${deleting?.id}`) ?? addInput)?.focus();
		}}
	>
		<AlertDialog.Header>
			<AlertDialog.Title class="wrap-anywhere">
				Delete the group {visibleText(deleting?.name ?? '')}?
			</AlertDialog.Title>
			<AlertDialog.Description>
				Its templates stay, in no group. No server changes.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Cancel</AlertDialog.Cancel>
			<Button variant="destructive" loading={pending} onclick={remove}>Delete group</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
