<!--
	Cloudflare API tokens: the panel's, on the Integrations page, or a person's own, on their
	account. A token is never sent back, only its last four characters.
-->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { DnsCredential, DnsCredentialsApi } from '#lib/api/domains.js';
	import type { Failure, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { ago } from '#lib/time.js';

	interface Props {
		api: DnsCredentialsApi;
		title: string;
		description: string;
	}

	let { api, title, description }: Props = $props();

	const uid = $props.id();

	let tokens = $state.raw<DnsCredential[]>();
	let failure = $state.raw<Failure>();
	let now = $state(Date.now());
	let testing = $state<Record<string, boolean>>({});
	/** Why the last test could not be run at all. */
	let refused = $state<Record<string, string>>({});

	let editing = $state.raw<DnsCredential>();
	let editorOpen = $state(false);
	let name = $state('');
	let token = $state('');
	let errors = $state<Record<string, string>>({});
	let removing = $state.raw<DnsCredential>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		now = Date.now();
		if (result.ok) tokens = result.data;
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	// A token that was typed and not sent is not kept.
	$effect(() => {
		if (!editorOpen) token = '';
	});

	function edit(entry?: DnsCredential) {
		editing = entry;
		name = entry?.name ?? '';
		token = '';
		editorOpen = true;
	}

	function replace(saved: DnsCredential) {
		now = Date.now();
		tokens = tokens?.map((other) => (other.id === saved.id ? saved : other));
	}

	async function save() {
		const wrong: Record<string, string> = {};
		if (!name.trim()) wrong.name = 'Fill this in.';
		if (!editing && !token.trim()) wrong.token = 'Enter the API token.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}

		const before = editing;
		let result: Result<DnsCredential>;
		if (before) {
			const body = {
				...(name.trim() === before.name ? {} : { name: name.trim() }),
				...(token.trim() ? { token: token.trim() } : {})
			};
			if (Object.keys(body).length === 0) return { ok: true as const, data: before };
			result = await api.update(before.id, body);
		} else result = await api.create({ name: name.trim(), token: token.trim() });
		token = '';

		if (result.ok) {
			if (before) replace(result.data);
			else {
				now = Date.now();
				tokens = [...(tokens ?? []), result.data];
			}
			toast('Token saved');
		} else if (result.code === 'name_taken') result.fields.name ??= 'That name is taken.';
		return result;
	}

	async function test(entry: DnsCredential) {
		testing[entry.id] = true;
		delete refused[entry.id];
		const result = await api.test(entry.id);
		delete testing[entry.id];
		if (result.ok) {
			replace(result.data);
			if (!result.data.problem) toast('The token works');
		} else refused[entry.id] = result.message;
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
		<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
			<h2
				bind:this={heading}
				id="{uid}-title"
				tabindex="-1"
				class="text-[15px] leading-[22px] font-semibold outline-none"
			>
				{title}
			</h2>
			<p class="text-[13px] text-text-secondary">{description}</p>
		</div>
		<Button disabled={!tokens} onclick={() => edit()}>
			<PlusIcon aria-hidden="true" />Add token
		</Button>
	</div>

	<div class={failure || !tokens ? 'border-t border-border p-4' : ''}>
		<LoadState what="Cloudflare tokens" {failure} loading={!tokens} onRetry={load}>
			{#if tokens?.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No Cloudflare tokens yet.
				</p>
			{:else}
				<ul aria-label={title}>
					{#each tokens ?? [] as entry (entry.id)}
						{const shown = $derived(visibleText(entry.name))}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
								<span class="text-sm font-medium wrap-anywhere">
									<UntrustedText text={entry.name} />
								</span>
								<span class="text-text-secondary">
									Ends in <span class="font-mono">{entry.last_four}</span>. Tested {ago(
										Date.parse(entry.tested_at),
										now
									)}.
								</span>
								<span role="status" class="wrap-anywhere text-danger">
									{#if testing[entry.id]}
										<span class="text-text-secondary">Testing…</span>
									{:else if refused[entry.id] || entry.problem}
										<UntrustedText text={refused[entry.id] || (entry.problem ?? '')} />
									{/if}
								</span>
							</div>
							<div class="flex flex-wrap gap-2">
								<Button
									variant="secondary"
									disabled={testing[entry.id]}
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
	title={editing ? 'Edit token' : 'Add Cloudflare token'}
	description="An API token with DNS Edit and Zone Read, and nothing more. The account’s global key is not accepted."
	action={editing ? 'Save changes' : 'Add token'}
	submit={save}
	class="sm:max-w-[560px]"
>
	<TextField label="Name" bind:value={name} error={errors.name} maxlength={64} />
	<TextField
		label={editing ? 'New API token (optional)' : 'API token'}
		type="password"
		bind:value={token}
		error={errors.token}
		hint={editing
			? 'Leave this empty to keep the one that is set.'
			: 'It is tried with Cloudflare, stored encrypted and never shown.'}
	/>
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Delete {visibleText(removing?.name ?? '')}?"
	description="The panel forgets this token. It stays valid at Cloudflare until you delete it there."
	action="Delete token"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		tokens = tokens?.filter((other) => other.id !== removing?.id);
		toast('Token deleted');
	}}
	focusAfter={() => heading}
/>
