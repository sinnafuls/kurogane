<!--
	Directories of nodes that are shown inside servers' containers, for admins. Which ones may
	be used is decided on each node, so only what the chosen nodes reported is offered.
-->
<script lang="ts">
	import FolderSymlinkIcon from '@lucide/svelte/icons/folder-symlink';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { CreateMount, Mount, MountsApi } from '#lib/api/admin.js';
	import type { Failure, Node, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';

	interface Props {
		api: MountsApi;
		nodes: (signal?: AbortSignal) => Promise<Result<{ items: Node[] }>>;
	}

	let { api, nodes: listNodes }: Props = $props();

	const uid = $props.id();

	let mounts = $state.raw<Mount[]>();
	let nodes = $state.raw<Node[]>([]);
	let failure = $state.raw<Failure>();

	let editing = $state.raw<Mount>();
	let editorOpen = $state(false);
	let removing = $state.raw<Mount>();
	let confirming = $state(false);
	let addButton = $state<HTMLElement | null>(null);

	const empty = { name: '', source: '', target: '', read_only: true, node_ids: [] as string[] };
	let form = $state({ ...empty });
	let errors = $state<Record<string, string>>({});

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const [list, all] = await Promise.all([api.list(own.signal), listNodes(own.signal)]);
		if (own.signal.aborted) return;
		if (!list.ok) failure = list;
		else if (!all.ok) failure = all;
		else {
			nodes = all.data.items;
			mounts = list.data;
		}
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	const anyAllowed = $derived(nodes.some((node) => node.mounts.length > 0));

	/** The directories that every chosen node reported. */
	const sources = $derived.by(() => {
		const chosen = nodes.filter((node) => form.node_ids.includes(node.id));
		const [first, ...rest] = chosen;
		return first
			? first.mounts.filter((path) => rest.every((node) => node.mounts.includes(path)))
			: [];
	});
	/** A mount keeps its directory while it is edited, even if a node no longer reports it. */
	const kept = $derived(
		editing && form.source === editing.source && !sources.includes(editing.source)
			? editing.source
			: undefined
	);

	function edit(mount?: Mount) {
		editing = mount;
		form = mount
			? {
					name: mount.name,
					source: mount.source,
					target: mount.target,
					read_only: mount.read_only,
					node_ids: [...mount.node_ids]
				}
			: { ...empty, node_ids: [] };
		editorOpen = true;
	}

	function choose(id: string, chosen: boolean) {
		form.node_ids = chosen ? [...form.node_ids, id] : form.node_ids.filter((other) => other !== id);
		// A directory that the nodes chosen now do not all allow is not kept by accident.
		const allowed = nodes
			.filter((node) => form.node_ids.includes(node.id))
			.every((node) => node.mounts.includes(form.source));
		if (!allowed && form.source !== editing?.source) form.source = '';
	}

	async function save() {
		const wrong: Record<string, string> = {};
		if (!form.name.trim()) wrong.name = 'Fill this in.';
		if (form.node_ids.length === 0) wrong.node_ids = 'Choose at least one node.';
		if (!form.source) wrong.source = 'Choose a directory.';
		if (!form.target.trim()) wrong.target = 'Fill this in.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const body: CreateMount = {
			name: form.name.trim(),
			source: form.source,
			target: form.target.trim(),
			read_only: form.read_only,
			node_ids: [...form.node_ids]
		};

		let result;
		if (editing) {
			const before = editing;
			const changed = Object.fromEntries(
				Object.entries(body).filter(
					([field, value]) => String(value) !== String(before[field as keyof Mount])
				)
			);
			if (Object.keys(changed).length === 0) return { ok: true as const, data: before };
			result = await api.update(before.id, changed);
		} else result = await api.create(body);

		if (result.ok) {
			const saved = result.data;
			mounts = editing
				? mounts?.map((other) => (other.id === saved.id ? saved : other))
				: [...(mounts ?? []), saved];
			toast('Mount saved');
		}
		if (!result.ok && result.code === 'name_taken') result.fields.name ??= 'That name is taken.';
		return result;
	}

	const nodeNames = (ids: string[]) =>
		ids
			.map((id) => visibleText(nodes.find((node) => node.id === id)?.name ?? 'a node'))
			.join(', ') || 'no node';
</script>

{#snippet actions()}
	<Button bind:ref={addButton} disabled={!mounts || !anyAllowed} onclick={() => edit()}>
		<PlusIcon aria-hidden="true" />Add mount
	</Button>
{/snippet}

{#snippet howTo()}
	To allow a directory, set <code class="font-mono break-all">AKAGANE_MOUNTS</code> on the node to
	the absolute paths, separated by commas, such as
	<code class="font-mono break-all">AKAGANE_MOUNTS=/srv/maps,/srv/shared</code>, and restart
	Akagane.
{/snippet}

<PageHeader
	title="Mounts"
	description="Directories of a node that servers see inside their containers."
	{actions}
/>

<LoadState what="mounts" {failure} loading={!mounts} onRetry={load}>
	{#if !anyAllowed}
		<p class="rounded-lg border border-border bg-surface p-4 text-[13px] leading-5">
			No node allows a directory to be mounted. {@render howTo()}
		</p>
	{/if}

	{#if mounts?.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><FolderSymlinkIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No mounts</h2></Empty.Title>
				<Empty.Description>
					A mount shares a directory of a node, such as a set of maps, with its servers.
				</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<ul class="overflow-hidden rounded-lg border border-border bg-surface">
			{#each mounts ?? [] as mount (mount.id)}
				{const shown = $derived(visibleText(mount.name))}
				<li
					class="flex flex-wrap items-center justify-between gap-3 border-b border-border px-4 py-4 last:border-0 sm:px-5"
				>
					<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
						<h2 class="text-sm font-medium wrap-anywhere"><UntrustedText text={mount.name} /></h2>
						<span class="font-mono text-xs break-all text-text-secondary">
							<UntrustedText text={mount.source} /> → <UntrustedText text={mount.target} />
						</span>
						<span class="text-text-secondary">
							{mount.read_only ? 'Read only' : 'Servers can write to it'}. On {nodeNames(
								mount.node_ids
							)}.
						</span>
					</div>
					<div class="flex flex-wrap gap-2">
						<Button variant="secondary" onclick={() => edit(mount)}>
							Edit<span class="sr-only"> {shown}</span>
						</Button>
						<Button
							variant="destructive"
							onclick={() => {
								removing = mount;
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
	title={editing ? 'Edit mount' : 'Add mount'}
	action={editing ? 'Save changes' : 'Add mount'}
	submit={save}
	class="sm:max-w-[560px]"
>
	<TextField label="Name" bind:value={form.name} error={errors.name} maxlength={64} />
	<fieldset
		class="flex flex-col gap-2"
		aria-describedby={errors.node_ids ? `${uid}-nodes-error` : undefined}
	>
		<legend class="mb-2 text-[13px] font-medium">Nodes</legend>
		{#each nodes as node (node.id)}
			{const chosen = $derived(form.node_ids.includes(node.id))}
			<div class="flex items-start gap-2 pointer-coarse:min-h-11">
				<Checkbox
					id="{uid}-{node.id}"
					checked={chosen}
					onCheckedChange={(on) => choose(node.id, on)}
					disabled={!chosen && node.mounts.length === 0}
					aria-invalid={errors.node_ids ? 'true' : undefined}
				/>
				<label for="{uid}-{node.id}" class="flex min-w-0 flex-col text-[13px]">
					<span class="wrap-anywhere">{visibleText(node.name)}</span>
					<span class="text-xs break-all text-text-secondary">
						{node.mounts.length > 0
							? `Allows ${node.mounts.map(visibleText).join(', ')}`
							: 'Allows no directory'}
					</span>
				</label>
			</div>
		{/each}
		{#if errors.node_ids}
			<p id="{uid}-nodes-error" class="text-[13px] text-danger">{errors.node_ids}</p>
		{/if}
	</fieldset>
	<SelectField
		label="Directory on the node"
		bind:value={form.source}
		error={errors.source}
		hint={form.node_ids.length === 0
			? 'Choose the nodes first.'
			: sources.length === 0
				? 'The chosen nodes allow no directory in common.'
				: 'Only what every chosen node allows.'}
	>
		<option value="">Choose a directory</option>
		{#each sources as path (path)}
			<option value={path}>{visibleText(path)}</option>
		{/each}
		{#if kept}
			<option value={kept}>{visibleText(kept)} (not reported now)</option>
		{/if}
	</SelectField>
	<TextField
		label="Path in the container"
		mono
		bind:value={form.target}
		error={errors.target}
		hint="Such as /mnt/maps."
		maxlength={255}
	/>
	<div class="flex items-center gap-2 pointer-coarse:min-h-11">
		<Checkbox id="{uid}-read-only" bind:checked={form.read_only} />
		<label for="{uid}-read-only" class="text-[13px]">Read only</label>
	</div>
	{#if !form.read_only}
		<p class="text-[13px] text-warning">
			Every server with this mount shares the directory, and each can change what the others see.
		</p>
	{/if}
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="The directory and its files stay on the nodes."
	action="Delete mount"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		mounts = mounts?.filter((other) => other.id !== removing?.id);
		toast('Mount deleted');
	}}
	focusAfter={() => addButton}
/>
