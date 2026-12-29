<!--
	S3-compatible storage for backups: the panel's, on its admin page, or a person's own, on
	their account. A secret key is never sent back, only whether there is one.
-->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { BackupStorage, StorageApi, StorageBody } from '#lib/api/data.js';
	import type { Failure } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';
	import { plural } from '#lib/features/templates/api.js';

	interface Props {
		api: StorageApi;
		/** The heading of the list. */
		title: string;
		description: string;
		level?: 1 | 2;
		/** A person's own storage must be public and use HTTPS. */
		own?: boolean;
	}

	let { api, title, description, level = 2, own = false }: Props = $props();

	const uid = $props.id();

	let storage = $state.raw<BackupStorage[]>();
	let failure = $state.raw<Failure>();
	/** What the last test of each said. */
	let tests = $state.raw<Record<string, { ok: boolean; text: string } | null>>({});

	let editing = $state.raw<BackupStorage>();
	let editorOpen = $state(false);
	let removing = $state.raw<BackupStorage>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	const empty: StorageBody = {
		name: '',
		endpoint: '',
		region: '',
		bucket: '',
		prefix: '',
		path_style: false,
		access_key_id: '',
		secret_access_key: ''
	};
	let form = $state<StorageBody>({ ...empty });
	let errors = $state<Record<string, string>>({});

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) storage = result.data;
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	function edit(entry?: BackupStorage) {
		editing = entry;
		form = entry ? { ...empty, ...pick(entry), secret_access_key: '' } : { ...empty };
		editorOpen = true;
	}

	function pick(entry: BackupStorage): Omit<StorageBody, 'secret_access_key'> {
		const { name, endpoint, region, bucket, prefix, path_style, access_key_id } = entry;
		return { name, endpoint, region, bucket, prefix, path_style, access_key_id };
	}

	/** Where backups are stored cannot move. */
	const held = $derived((editing?.backups ?? 0) > 0);
	const moved = $derived(!!editing && form.endpoint.trim() !== editing.endpoint);

	async function save() {
		const trimmed: StorageBody = {
			...form,
			name: form.name.trim(),
			endpoint: form.endpoint.trim(),
			region: form.region.trim(),
			bucket: form.bucket.trim(),
			prefix: form.prefix.trim(),
			access_key_id: form.access_key_id.trim()
		};
		const wrong: Record<string, string> = {};
		for (const field of ['name', 'endpoint', 'region', 'bucket', 'access_key_id'] as const) {
			if (!trimmed[field]) wrong[field] = 'Fill this in.';
		}
		if (!trimmed.secret_access_key && (!editing || moved || !editing.secret_set)) {
			wrong.secret_access_key = moved
				? 'Enter it again for the new endpoint.'
				: 'Enter the secret key.';
		}
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}

		let result;
		if (editing) {
			const before = editing;
			const changed = Object.fromEntries(
				Object.entries(trimmed).filter(([field, value]) =>
					field === 'secret_access_key'
						? value !== ''
						: value !== before[field as keyof StorageBody & keyof BackupStorage]
				)
			);
			if (Object.keys(changed).length === 0) return { ok: true as const, data: before };
			result = await api.update(before.id, changed);
		} else result = await api.create(trimmed);

		if (result.ok) {
			const saved = result.data;
			storage = editing
				? storage?.map((other) => (other.id === saved.id ? saved : other))
				: [...(storage ?? []), saved];
			const { [saved.id]: _, ...rest } = tests;
			tests = rest;
			toast('Storage saved');
		}
		if (!result.ok && result.code === 'name_taken') result.fields.name ??= 'That name is taken.';
		return result;
	}

	async function test(entry: BackupStorage) {
		tests = { ...tests, [entry.id]: null };
		const result = await api.test(entry.id);
		tests = {
			...tests,
			[entry.id]: !result.ok
				? { ok: false, text: result.message }
				: result.data.ok
					? { ok: true, text: 'Writing, reading and deleting worked.' }
					: { ok: false, text: result.data.problem ?? 'It did not work.' }
		};
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
		<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
			<svelte:element
				this={`h${level}`}
				bind:this={heading}
				id="{uid}-title"
				tabindex="-1"
				class={level === 1
					? 'text-2xl font-semibold tracking-tight outline-none'
					: 'text-[15px] leading-[22px] font-semibold outline-none'}
			>
				{title}
			</svelte:element>
			<p class="text-[13px] text-text-secondary">{description}</p>
		</div>
		<Button disabled={!storage} onclick={() => edit()}>
			<PlusIcon aria-hidden="true" />Add storage
		</Button>
	</div>

	<div class={failure || !storage ? 'border-t border-border p-4' : ''}>
		<LoadState what="storage" {failure} loading={!storage} onRetry={load}>
			{#if storage?.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No storage yet. Backups stay on the node’s own disk.
				</p>
			{:else}
				<ul>
					{#each storage ?? [] as entry (entry.id)}
						{const shown = $derived(visibleText(entry.name))}
						{const tested = $derived(tests[entry.id])}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
								<span class="text-sm font-medium wrap-anywhere">
									<UntrustedText text={entry.name} />
								</span>
								<span class="break-all text-text-secondary">
									<UntrustedText
										text="{entry.endpoint} · {entry.bucket}{entry.prefix ? `/${entry.prefix}` : ''}"
									/>
								</span>
								<span class="text-text-secondary">
									{plural(entry.backups, 'backup')}. Secret key {entry.secret_set
										? 'set'
										: 'not set'}.
								</span>
								<span role="status" class={tested?.ok ? 'text-running' : 'text-danger'}>
									{#if entry.id in tests}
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
									disabled={entry.id in tests && !tested}
									onclick={() => test(entry)}
								>
									Test<span class="sr-only"> {shown}</span>
								</Button>
								<Button variant="secondary" onclick={() => edit(entry)}>
									Edit<span class="sr-only"> {shown}</span>
								</Button>
								<Button
									variant="destructive"
									onclick={() => {
										removing = entry;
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
	</div>
</section>

<FormDialog
	bind:open={editorOpen}
	bind:errors
	title={editing ? 'Edit storage' : 'Add storage'}
	description="S3-compatible storage. It is tried with a small object before it is saved."
	action={editing ? 'Save changes' : 'Add storage'}
	submit={save}
	class="sm:max-w-[560px]"
>
	<TextField label="Name" bind:value={form.name} error={errors.name} maxlength={64} />
	<TextField
		label="Endpoint"
		mono
		bind:value={form.endpoint}
		error={errors.endpoint}
		disabled={held}
		hint={own ? 'An https address that is public.' : 'Such as https://s3.example.com.'}
	/>
	<div class="grid gap-4 sm:grid-cols-2">
		<TextField label="Region" mono bind:value={form.region} error={errors.region} />
		<TextField label="Bucket" mono bind:value={form.bucket} error={errors.bucket} disabled={held} />
	</div>
	<TextField
		label="Prefix (optional)"
		mono
		bind:value={form.prefix}
		error={errors.prefix}
		disabled={held}
		hint={held ? 'Endpoint, bucket and prefix stay while backups are stored there.' : undefined}
	/>
	<div class="flex items-center gap-2">
		<Checkbox id="{uid}-path" bind:checked={form.path_style} />
		<label for="{uid}-path" class="text-sm">Path-style addresses</label>
	</div>
	<TextField
		label="Access key ID"
		mono
		bind:value={form.access_key_id}
		error={errors.access_key_id}
	/>
	<TextField
		label="Secret access key"
		type="password"
		bind:value={form.secret_access_key}
		error={errors.secret_access_key}
		hint={!editing?.secret_set
			? 'It is stored encrypted and never shown.'
			: moved
				? 'The endpoint changed, so enter it again.'
				: 'One is set. Leave this empty to keep it.'}
	/>
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="The panel forgets this storage and its keys. Nothing in the bucket is touched."
	action="Delete storage"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		storage = storage?.filter((other) => other.id !== removing?.id);
		toast('Storage deleted');
	}}
	focusAfter={() => heading}
/>
