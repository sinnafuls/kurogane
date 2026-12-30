<!-- A node's name, its addresses and how much its servers may be given in all. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { updateNode, type Failure, type Node } from '#lib/api/panel.js';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { bytesLimit } from '#lib/features/console/units.js';

	interface Props {
		open: boolean;
		node: Node | undefined;
		onSaved: () => void;
		onFailure?: (failure: Failure) => void;
	}

	let { open = $bindable(false), node, onSaved, onFailure }: Props = $props();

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

	const blank = {
		name: '',
		public_address: '',
		public_ip: '',
		memory_limit_bytes: '',
		disk_limit_bytes: ''
	};
	// What the fields said when the dialog opened: only what differs from it is sent.
	let before = $state.raw(blank);
	let fields = $state(blank);
	let errors = $state<Record<string, string>>({});

	$effect(() => {
		if (!open) return;
		untrack(() => {
			if (!node) return;
			before = typed(node);
			fields = { ...before };
		});
	});

	async function save() {
		if (!node) return undefined;
		const body: Parameters<typeof updateNode>[1] = {};
		const wrong: Record<string, string> = {};
		const name = fields.name.trim();
		const address = fields.public_address.trim();
		const ip = fields.public_ip.trim();
		if (name !== before.name) body.name = name;
		if (address !== before.public_address) body.public_address = address;
		if (ip !== before.public_ip) body.public_ip = ip || null;
		for (const key of ['memory_limit_bytes', 'disk_limit_bytes'] as const) {
			const text = fields[key].trim();
			// A limit that was not edited keeps its exact number of bytes.
			if (text === before[key]) continue;
			const bytes = /^\d+(\.\d+)?$/.test(text) ? Math.round(Number(text) * GIB) : 0;
			if (!text) body[key] = null;
			else if (bytes > 0 && Number.isSafeInteger(bytes)) body[key] = bytes;
			else wrong[key] = 'Enter a size in GB above 0, or leave it empty for no limit.';
		}
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}

		const result = await updateNode(node.id, body);
		if (result.ok) onSaved();
		else {
			onFailure?.(result);
			if (result.code === 'name_taken') return { ...result, fields: { name: result.message } };
		}
		return result;
	}

	const size = (bytes: number) => (bytes > 0 ? bytesLimit(bytes) : '0 GB');

	function hint(allocated: number, total: number | undefined): string {
		const machine = total
			? `The machine has ${size(total)}.`
			: 'The machine’s size is not known yet.';
		return `${size(allocated)} given to servers now. ${machine}`;
	}
</script>

<FormDialog
	bind:open
	bind:errors
	title="Edit {visibleText(node?.name ?? '')}"
	description="Under a limit, servers can be given no more than that in all. Leave a limit empty for none."
	action="Save changes"
	submit={save}
>
	<TextField label="Name" bind:value={fields.name} error={errors.name} maxlength={64} />
	<TextField
		label="Public address"
		bind:value={fields.public_address}
		error={errors.public_address}
		hint="The host name or IP address the node is reached at."
		maxlength={253}
		mono
		data-private
	/>
	<TextField
		label="IP shown for servers (optional)"
		bind:value={fields.public_ip}
		error={errors.public_ip}
		hint="Shown as their address in place of the public address."
		mono
		data-private
	/>
	<TextField
		label="Memory limit (GB)"
		bind:value={fields.memory_limit_bytes}
		error={errors.memory_limit_bytes}
		hint={hint(node?.memory_allocated_bytes ?? 0, node?.system?.memory_bytes)}
		inputmode="decimal"
	/>
	<TextField
		label="Disk limit (GB)"
		bind:value={fields.disk_limit_bytes}
		error={errors.disk_limit_bytes}
		hint={hint(node?.disk_allocated_bytes ?? 0, node?.system?.disk_bytes)}
		inputmode="decimal"
	/>
</FormDialog>
