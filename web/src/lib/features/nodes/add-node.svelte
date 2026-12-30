<!--
	Adds a node in two steps on one page: its name and address, then the enrollment token. With
	`node` the first step is skipped and a token is made for that node.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { onDestroy, tick } from 'svelte';
	import {
		createNode,
		type CreateNode,
		type Enrollment,
		type Failure,
		type Node,
		type NodeCreated,
		type Result
	} from '#lib/api/panel.js';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import EnrollmentStep from './enrollment-step.svelte';

	interface Props {
		node?: Pick<Node, 'id' | 'name'>;
		onFailure?: (failure: Failure) => void;
		create?: (body: CreateNode) => Promise<Result<NodeCreated>>;
		renew?: (nodeId: string) => Promise<Result<Enrollment>>;
		watch?: (nodeId: string, signal?: AbortSignal) => Promise<Result<Node>>;
	}

	let { node, onFailure, create = createNode, renew, watch }: Props = $props();

	const uid = $props.id();
	type FieldName = 'name' | 'public_address';

	let name = $state('');
	let address = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<FieldName, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let created = $state.raw<NodeCreated>();
	const target = $derived(created?.node ?? node);
	let guarding = $state(false);

	let nameInput = $state<HTMLInputElement | null>(null);
	let addressInput = $state<HTMLInputElement | null>(null);
	// An answer that arrives after the page has gone is dropped.
	let gone = false;
	onDestroy(() => (gone = true));

	async function fail(text: string, focus?: HTMLElement | null) {
		pending = false;
		message = text;
		attempt += 1;
		await tick();
		focus?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const body = { name: name.trim(), public_address: address.trim() };
		fields = {};
		if (!body.name) fields.name = 'Give the node a name.';
		if (!body.public_address) fields.public_address = 'Enter the address players connect to.';
		if (fields.name || fields.public_address) {
			await fail('', fields.name ? nameInput : addressInput);
			return;
		}

		pending = true;
		const result = await create(body);
		if (gone) return;
		if (result.ok) {
			created = result.data;
			return;
		}

		onFailure?.(result);
		const known: Partial<Record<FieldName, string>> = {};
		if (result.fields.name) known.name = result.fields.name;
		if (result.fields.public_address) known.public_address = result.fields.public_address;
		if (result.code === 'name_taken') known.name = 'Another node already has this name.';
		fields = known;
		if (known.name) await fail('', nameInput);
		else if (known.public_address) await fail('', addressInput);
		else await fail(result.message);
	}
</script>

<div class="flex w-full max-w-[520px] flex-col gap-4">
	{#if !target}
		<form novalidate onsubmit={submit} class="flex flex-col gap-4">
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}

			<Field.Field>
				<Field.Label for="{uid}-name">Name</Field.Label>
				<Input
					bind:ref={nameInput}
					bind:value={name}
					oninput={() => delete fields.name}
					id="{uid}-name"
					name="name"
					maxlength={64}
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					placeholder="london-01"
					class="font-mono"
					aria-required="true"
					aria-invalid={fields.name ? 'true' : undefined}
					aria-describedby={fields.name ? `${uid}-name-error` : undefined}
				/>
				{#if fields.name}
					<Field.Error id="{uid}-name-error">{fields.name}</Field.Error>
				{/if}
			</Field.Field>

			<Field.Field>
				<Field.Label for="{uid}-address">Public address</Field.Label>
				<Input
					bind:ref={addressInput}
					bind:value={address}
					oninput={() => delete fields.public_address}
					id="{uid}-address"
					name="public_address"
					maxlength={253}
					inputmode="url"
					autocomplete="off"
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					placeholder="node1.example.com"
					class="font-mono"
					aria-required="true"
					aria-invalid={fields.public_address ? 'true' : undefined}
					aria-describedby="{uid}-address-hint{fields.public_address
						? ` ${uid}-address-error`
						: ''}"
				/>
				<Field.Description id="{uid}-address-hint">
					The host name or IP address players connect to. It is shown in every server address.
				</Field.Description>
				{#if fields.public_address}
					<Field.Error id="{uid}-address-error">{fields.public_address}</Field.Error>
				{/if}
			</Field.Field>

			<div class="flex flex-wrap justify-end gap-2">
				<Button variant="outline" href={resolve('/(app)/admin/nodes')}>Cancel</Button>
				<Button type="submit" loading={pending}>Create node</Button>
			</div>
		</form>
	{:else}
		<EnrollmentStep
			node={target}
			title="Enroll {visibleText(target.name)}"
			initial={created?.enrollment}
			auto={!created}
			bind:guarding
			{onFailure}
			{renew}
			{watch}
		>
			{#snippet actions(connected)}
				<Button variant="outline" href={resolve('/(app)/admin/nodes')}>Back to nodes</Button>
				{#if connected}
					<Button href={resolve('/(app)/admin/nodes/[id]', { id: target.id })}>Open node</Button>
				{/if}
			{/snippet}
		</EnrollmentStep>
	{/if}
</div>

<LeaveGuard when={guarding} title="Leave this page?">
	The token cannot be shown again. A new one can be made on the node's page.
</LeaveGuard>
