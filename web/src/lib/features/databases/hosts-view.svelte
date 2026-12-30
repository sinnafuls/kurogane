<!-- The MySQL and MariaDB servers that databases are made on. For admins. -->
<script lang="ts">
	import DatabaseIcon from '@lucide/svelte/icons/database';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type {
		DatabaseHost,
		DatabaseHostBody,
		DatabaseHostsApi,
		DatabaseTls
	} from '#lib/api/data.js';
	import type { Failure, Node, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { plural } from '#lib/features/templates/api.js';

	interface Props {
		api: DatabaseHostsApi;
		/** For limiting a host to one node. */
		nodes: (signal?: AbortSignal) => Promise<Result<{ items: Node[] }>>;
	}

	let { api, nodes: listNodes }: Props = $props();

	let hosts = $state.raw<DatabaseHost[]>();
	let nodes = $state.raw<Node[]>([]);
	let failure = $state.raw<Failure>();
	let tests = $state.raw<Record<string, { ok: boolean; text: string } | null>>({});

	let editing = $state.raw<DatabaseHost>();
	let editorOpen = $state(false);
	let removing = $state.raw<DatabaseHost>();
	let confirming = $state(false);
	let addButton = $state<HTMLElement | null>(null);

	const empty = {
		name: '',
		address: '',
		port: '3306',
		public_address: '',
		public_port: '',
		tls: 'required' as DatabaseTls,
		username: '',
		password: '',
		node_id: ''
	};
	let form = $state({ ...empty });
	let errors = $state<Record<string, string>>({});

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const [list, all] = await Promise.all([api.list(own.signal), listNodes(own.signal)]);
		if (own.signal.aborted) return;
		if (all.ok) nodes = all.data.items;
		if (list.ok) hosts = list.data;
		else failure = list;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	function edit(host?: DatabaseHost) {
		editing = host;
		form = host
			? {
					name: host.name,
					address: host.address,
					port: String(host.port),
					public_address: host.public_address ?? '',
					public_port: host.public_port === null ? '' : String(host.public_port),
					tls: host.tls,
					username: host.username,
					password: '',
					node_id: host.node_id ?? ''
				}
			: { ...empty };
		editorOpen = true;
	}

	const held = $derived((editing?.databases ?? 0) > 0);
	const moved = $derived(
		!!editing &&
			(form.address.trim() !== editing.address ||
				form.port.trim() !== String(editing.port) ||
				form.tls !== editing.tls)
	);

	const port = (text: string) => {
		const number = Number(text.trim());
		return Number.isInteger(number) && number >= 1 && number <= 65535 ? number : undefined;
	};

	async function save() {
		const wrong: Record<string, string> = {};
		for (const field of ['name', 'address', 'username'] as const) {
			if (!form[field].trim()) wrong[field] = 'Fill this in.';
		}
		if (port(form.port) === undefined) wrong.port = 'A port from 1 to 65535.';
		if (form.public_port.trim() && port(form.public_port) === undefined) {
			wrong.public_port = 'A port from 1 to 65535.';
		}
		if (!form.password && (!editing || moved || !editing.password_set)) {
			wrong.password = moved ? 'Enter it again for this connection.' : 'Enter the password.';
		}
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const body: DatabaseHostBody = {
			name: form.name.trim(),
			address: form.address.trim(),
			port: port(form.port) as number,
			public_address: form.public_address.trim() || null,
			public_port: form.public_port.trim() ? (port(form.public_port) as number) : null,
			tls: form.tls,
			username: form.username.trim(),
			password: form.password,
			node_id: form.node_id || null
		};

		let result;
		if (editing) {
			const before = editing;
			const changed = Object.fromEntries(
				Object.entries(body).filter(([field, value]) =>
					field === 'password' ? value !== '' : value !== before[field as keyof DatabaseHost]
				)
			);
			if (Object.keys(changed).length === 0) return { ok: true as const, data: before };
			result = await api.update(before.id, changed);
		} else result = await api.create(body);

		if (result.ok) {
			const saved = result.data;
			hosts = editing
				? hosts?.map((other) => (other.id === saved.id ? saved : other))
				: [...(hosts ?? []), saved];
			const { [saved.id]: _, ...rest } = tests;
			tests = rest;
			toast('Database host saved');
		}
		if (!result.ok && result.code === 'name_taken') result.fields.name ??= 'That name is taken.';
		return result;
	}

	async function test(host: DatabaseHost) {
		tests = { ...tests, [host.id]: null };
		const result = await api.test(host.id);
		tests = {
			...tests,
			[host.id]: !result.ok
				? { ok: false, text: result.message }
				: result.data.ok
					? { ok: true, text: `Signed in. ${result.data.version ?? ''}`.trim() }
					: { ok: false, text: result.data.problem ?? 'It did not work.' }
		};
	}

	const nodeName = (id: string | null) =>
		id === null
			? 'servers on every node'
			: `servers on ${visibleText(nodes.find((node) => node.id === id)?.name ?? 'one node')}`;
	const tlsWords: Record<DatabaseTls, string> = {
		off: 'not encrypted',
		required: 'encrypted',
		verified: 'encrypted and verified'
	};
</script>

{#snippet actions()}
	<Button bind:ref={addButton} disabled={!hosts} onclick={() => edit()}>
		<PlusIcon aria-hidden="true" />Add host
	</Button>
{/snippet}

<PageHeader
	title="Database hosts"
	description="MySQL and MariaDB servers that databases of game servers are made on."
	{actions}
/>

<LoadState what="database hosts" {failure} loading={!hosts} onRetry={load}>
	{#if hosts?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><DatabaseIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No database hosts</h2></Empty.Title>
				<Empty.Description>Without one, servers cannot have databases.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul class="overflow-hidden rounded-lg border border-border bg-surface">
			{#each hosts ?? [] as host (host.id)}
				{const shown = $derived(visibleText(host.name))}
				{const tested = $derived(tests[host.id])}
				<li
					class="flex flex-wrap items-center justify-between gap-3 border-b border-border px-4 py-4 last:border-0 sm:px-5"
				>
					<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
						<h2 class="text-sm font-medium wrap-anywhere"><UntrustedText text={host.name} /></h2>
						<span class="break-all text-text-secondary">
							<span data-private>
								<UntrustedText text="{host.username} at {host.address}:{host.port}" />
							</span>, {tlsWords[host.tls]}
						</span>
						<span class="text-text-secondary">
							{plural(host.databases, 'database')}, for {nodeName(host.node_id)}. Password {host.password_set
								? 'set'
								: 'not set'}.
						</span>
						<span role="status" class={tested?.ok ? 'text-running' : 'text-danger'}>
							{#if host.id in tests}
								{#if tested}
									<span class="wrap-anywhere"><UntrustedText text={tested.text} /></span>
								{:else}
									<span class="text-text-secondary">Testing…</span>
								{/if}
							{/if}
						</span>
					</div>
					<div class="flex flex-wrap gap-2">
						<Button
							variant="secondary"
							disabled={host.id in tests && !tested}
							onclick={() => test(host)}
						>
							Test<span class="sr-only"> {shown}</span>
						</Button>
						<Button variant="secondary" onclick={() => edit(host)}>
							Edit<span class="sr-only"> {shown}</span>
						</Button>
						<Button
							variant="destructive"
							onclick={() => {
								removing = host;
								confirming = true;
							}}
						>
							Delete<span class="sr-only"> {shown}</span>
						</Button>
					</div>
				</li>
			{/each}
		</ul>
	{/if}
</LoadState>

<FormDialog
	bind:open={editorOpen}
	bind:errors
	title={editing ? 'Edit database host' : 'Add database host'}
	description="The panel signs in and checks the account before it saves."
	action={editing ? 'Save changes' : 'Add host'}
	submit={save}
	class="sm:max-w-[560px]"
>
	<TextField label="Name" bind:value={form.name} error={errors.name} maxlength={64} />
	<div class="grid gap-4 sm:grid-cols-[1fr_7rem]">
		<TextField
			label="Address"
			mono
			bind:value={form.address}
			error={errors.address}
			disabled={held}
			hint={held ? 'Address and port stay while it has databases.' : 'Where the panel connects.'}
		/>
		<TextField
			label="Port"
			type="number"
			bind:value={form.port}
			error={errors.port}
			disabled={held}
		/>
	</div>
	<div class="grid gap-4 sm:grid-cols-[1fr_7rem]">
		<TextField
			label="Public address (optional)"
			mono
			bind:value={form.public_address}
			error={errors.public_address}
			hint="Where game servers connect, if it differs."
		/>
		<TextField
			label="Public port"
			type="number"
			bind:value={form.public_port}
			error={errors.public_port}
		/>
	</div>
	<SelectField label="Encryption" bind:value={form.tls} error={errors.tls}>
		<option value="off">Off</option>
		<option value="required">Required, certificate not checked</option>
		<option value="verified">Required and verified</option>
	</SelectField>
	<div class="grid gap-4 sm:grid-cols-2">
		<TextField label="Username" mono bind:value={form.username} error={errors.username} />
		<TextField
			label="Password"
			type="password"
			bind:value={form.password}
			error={errors.password}
			hint={!editing?.password_set
				? 'Stored encrypted, never shown.'
				: moved
					? 'Enter it again.'
					: 'Set. Empty keeps it.'}
		/>
	</div>
	<SelectField label="Used by" bind:value={form.node_id} error={errors.node_id}>
		<option value="">Servers on every node</option>
		{#each nodes as node (node.id)}
			<option value={node.id}>Servers on {visibleText(node.name)}</option>
		{/each}
	</SelectField>
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="The panel forgets this host and its password."
	action="Delete host"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		hosts = hosts?.filter((other) => other.id !== removing?.id);
		toast('Database host deleted');
	}}
	focusAfter={() => addButton}
/>
