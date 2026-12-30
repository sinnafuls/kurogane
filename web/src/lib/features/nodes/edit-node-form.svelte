<!--
	A node's name, its addresses and how much its servers may be given in all. The node is asked
	for again while the form is open; a field that was typed in, or has the cursor, keeps its text.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { updateNode, type Failure, type Node } from '#lib/api/panel.js';
	import TextField from '#lib/components/app/text-field.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { size } from './node-text.js';

	interface Props {
		node: Node;
		/** True while something typed has not been saved. */
		dirty?: boolean;
		onSaved: (node: Node) => void;
		onFailure?: (failure: Failure) => void;
	}

	let { node, dirty = $bindable(false), onSaved, onFailure }: Props = $props();

	const uid = $props.id();
	const GIB = 1024 ** 3;

	function typed(subject: Node) {
		const gigabytes = (bytes: number | null) =>
			bytes === null ? '' : String(Math.round((bytes / GIB) * 1000) / 1000);
		return {
			name: subject.name,
			public_address: subject.public_address,
			public_ip: subject.public_ip ?? '',
			memory_limit_bytes: gigabytes(subject.memory_limit_bytes),
			disk_limit_bytes: gigabytes(subject.disk_limit_bytes)
		};
	}
	type Fields = ReturnType<typeof typed>;

	// What the panel last said: only what differs from it is sent.
	const before = $state(untrack(() => typed(node)));
	const fields = $state(untrack(() => typed(node)));
	const keys = Object.keys(untrack(() => before)) as (keyof Fields)[];
	let errors = $state<Record<string, string>>({});
	let saving = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let form = $state<HTMLFormElement | null>(null);

	const changed = $derived(keys.some((key) => fields[key].trim() !== before[key]));
	$effect(() => {
		dirty = changed;
	});

	/** Takes what the panel says. `sent` is what the fields held when they were saved. */
	function adopt(next: Node, sent?: Fields) {
		const latest = typed(next);
		for (const key of keys) {
			const untouched = fields[key] === (sent ?? before)[key];
			// Left wholly alone while the cursor is in it, so that it is not sent back either.
			if (untouched && !sent && form?.elements.namedItem(key) === document.activeElement) continue;
			if (untouched) fields[key] = latest[key];
			before[key] = latest[key];
		}
	}

	$effect(() => {
		const next = node;
		untrack(() => adopt(next));
	});

	function discard() {
		Object.assign(fields, before);
		errors = {};
		message = '';
	}

	/** Puts focus in the first field that is wrong, or says above them what no field explains. */
	async function fail(found: Record<string, string>, text = '') {
		saving = false;
		errors = found;
		attempt += 1;
		await tick();
		const wrong = form?.querySelector<HTMLElement>('[aria-invalid="true"]');
		wrong?.focus();
		message = wrong ? '' : text;
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (saving || !changed) return;
		const sent = { ...fields };
		const body: Parameters<typeof updateNode>[1] = {};
		const wrong: Record<string, string> = {};
		const name = sent.name.trim();
		const address = sent.public_address.trim();
		const ip = sent.public_ip.trim();
		if (name !== before.name) body.name = name;
		if (address !== before.public_address) body.public_address = address;
		if (ip !== before.public_ip) body.public_ip = ip || null;
		for (const key of ['memory_limit_bytes', 'disk_limit_bytes'] as const) {
			const text = sent[key].trim();
			// A limit that was not edited keeps its exact number of bytes.
			if (text === before[key]) continue;
			const bytes = /^\d+(\.\d+)?$/.test(text) ? Math.round(Number(text) * GIB) : 0;
			if (!text) body[key] = null;
			else if (bytes > 0 && Number.isSafeInteger(bytes)) body[key] = bytes;
			else wrong[key] = 'Enter a size in GB above 0, or leave it empty for no limit.';
		}
		if (Object.keys(wrong).length > 0) {
			await fail(wrong);
			return;
		}

		saving = true;
		errors = {};
		message = '';
		const result = await updateNode(node.id, body);
		if (result.ok) {
			saving = false;
			adopt(result.data, sent);
			onSaved(result.data);
			toast('Node saved.');
			return;
		}
		onFailure?.(result);
		const found =
			result.code === 'name_taken' ? { ...result.fields, name: result.message } : result.fields;
		await fail(found, Object.values(found)[0] ?? result.message);
	}

	function hint(allocated: number, total: number | undefined): string {
		const machine = total
			? `The machine has ${size(total)}.`
			: 'The machine’s size is not known yet.';
		return `${size(allocated)} given to servers now. ${machine}`;
	}

	const heading = 'text-[15px] leading-[22px] font-semibold';
</script>

<form bind:this={form} novalidate onsubmit={save} class="flex min-w-0 flex-col gap-8">
	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text wrap-anywhere">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}

	<section aria-labelledby="{uid}-general" class="flex flex-col gap-3.5">
		<h2 id="{uid}-general" class={heading}>General</h2>
		<TextField
			label="Name"
			name="name"
			bind:value={fields.name}
			error={errors.name}
			maxlength={64}
			mono
		/>
	</section>

	<section aria-labelledby="{uid}-addresses" class="flex flex-col gap-3.5">
		<h2 id="{uid}-addresses" class={heading}>Addresses</h2>
		<TextField
			label="Public address"
			name="public_address"
			bind:value={fields.public_address}
			error={errors.public_address}
			hint="The host name or IP address the node is reached at."
			maxlength={253}
			mono
			data-private
		/>
		<TextField
			label="IP shown for servers (optional)"
			name="public_ip"
			bind:value={fields.public_ip}
			error={errors.public_ip}
			hint="Shown as their address in place of the public address."
			mono
			data-private
		/>
	</section>

	<section aria-labelledby="{uid}-limits" class="flex flex-col gap-3.5">
		<div class="flex flex-col gap-1">
			<h2 id="{uid}-limits" class={heading}>Limits</h2>
			<p class="text-[13px] leading-5 text-text-secondary">
				Under a limit, servers can be given no more than that in all. Leave a limit empty for none.
			</p>
		</div>
		<div class="grid grid-cols-[repeat(auto-fit,minmax(min(220px,100%),1fr))] items-start gap-4">
			<TextField
				label="Memory limit (GB)"
				name="memory_limit_bytes"
				bind:value={fields.memory_limit_bytes}
				error={errors.memory_limit_bytes}
				hint={hint(node.memory_allocated_bytes, node.system?.memory_bytes)}
				inputmode="decimal"
			/>
			<TextField
				label="Disk limit (GB)"
				name="disk_limit_bytes"
				bind:value={fields.disk_limit_bytes}
				error={errors.disk_limit_bytes}
				hint={hint(node.disk_allocated_bytes, node.system?.disk_bytes)}
				inputmode="decimal"
			/>
		</div>
	</section>

	<div class="flex flex-wrap items-center justify-end gap-2 border-t border-border pt-4">
		<p role="status" class="mr-auto text-[13px] text-warning">
			{changed ? 'Unsaved changes' : ''}
		</p>
		{#if changed}
			<Button variant="outline" disabled={saving} onclick={discard}>Discard</Button>
		{/if}
		<Button type="submit" loading={saving} disabled={!changed}>Save changes</Button>
	</div>
</form>
