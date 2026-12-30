<!-- The domains that everyone may give their servers names on, for admins. -->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type {
		DnsCredential,
		DnsCredentialsApi,
		SharedDomain,
		SharedDomainsApi
	} from '#lib/api/domains.js';
	import type { Failure } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Switch } from '#lib/components/ui/switch/index.js';
	import { plural } from '#lib/features/templates/api.js';
	import ZoneField from './zone-field.svelte';

	interface Props {
		api: SharedDomainsApi;
		/** The panel's own tokens. */
		credentials: DnsCredentialsApi;
	}

	let { api, credentials }: Props = $props();

	const uid = $props.id();

	let domains = $state.raw<SharedDomain[]>();
	let failure = $state.raw<Failure>();
	/** The domain being switched on or off. */
	let busy = $state<string>();

	let tokens = $state.raw<DnsCredential[]>();
	let sharing = $state(false);
	let editing = $state.raw<SharedDomain>();
	let editorOpen = $state(false);
	let removing = $state.raw<SharedDomain>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	let credential = $state('');
	let zone = $state('');
	let perServer = $state('1');
	let reserved = $state('');
	let errors = $state<Record<string, string>>({});

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) domains = result.data;
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	async function share() {
		tokens = undefined;
		credential = '';
		zone = '';
		perServer = '1';
		reserved = '';
		sharing = true;
		const result = await credentials.list();
		if (!result.ok) {
			errors = { credential_id: result.message };
			return;
		}
		tokens = result.data;
		credential = tokens[0]?.id ?? '';
	}

	function edit(entry: SharedDomain) {
		editing = entry;
		perServer = String(entry.per_server);
		reserved = entry.reserved.join(', ');
		editorOpen = true;
	}

	/** What the two dialogs share: how many a server may have, and the names nobody gets. */
	function rules(wrong: Record<string, string>) {
		const number = Number(perServer.trim());
		if (!perServer.trim() || !Number.isInteger(number) || number < 0 || number > 100) {
			wrong.per_server = 'A whole number from 0 to 100.';
		}
		return { per_server: number, reserved: reserved.split(/[\s,]+/).filter(Boolean) };
	}

	async function add() {
		const wrong: Record<string, string> = {};
		if (!credential) wrong.credential_id = 'Choose a token.';
		if (!zone) wrong.zone_id = 'Choose a domain.';
		const body = rules(wrong);
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.create({ credential_id: credential, zone_id: zone, ...body });
		if (result.ok) {
			domains = [...(domains ?? []), result.data];
			toast('Domain shared');
		} else if (result.code === 'name_taken') result.fields.zone_id ??= 'It is shared already.';
		return result;
	}

	function replace(saved: SharedDomain) {
		domains = domains?.map((other) => (other.id === saved.id ? saved : other));
	}

	async function save() {
		const wrong: Record<string, string> = {};
		const body = rules(wrong);
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.update(editing?.id ?? '', body);
		if (result.ok) {
			replace(result.data);
			toast('Domain saved');
		}
		return result;
	}

	async function toggle(entry: SharedDomain, enabled: boolean) {
		busy = entry.id;
		const result = await api.update(entry.id, { enabled });
		busy = undefined;
		if (result.ok) replace(result.data);
		else if (result.code !== 'unauthenticated') {
			toast.error(`Could not change ${visibleText(entry.domain)}. ${result.message}`);
		}
	}
</script>

{#snippet ruleFields()}
	<TextField
		label="Names per server"
		type="number"
		mono
		bind:value={perServer}
		error={errors.per_server}
	/>
	<TextField
		label="Reserved names (optional)"
		bind:value={reserved}
		error={errors.reserved}
		hint="Separated by commas or spaces. www, mail and panel are always reserved."
	/>
{/snippet}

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
				Shared domains
			</h2>
			<p class="text-[13px] text-text-secondary">
				Domains that everyone may give their servers names on. The names lead to the server’s node.
			</p>
		</div>
		<Button disabled={!domains} onclick={share}>
			<PlusIcon aria-hidden="true" />Share a domain
		</Button>
	</div>

	<div class={failure || !domains ? 'border-t border-border p-4' : ''}>
		<LoadState what="shared domains" {failure} loading={!domains} onRetry={load}>
			{#if domains?.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No shared domains yet.
				</p>
			{:else}
				<ul aria-label="Shared domains">
					{#each domains ?? [] as entry (entry.id)}
						{const shown = $derived(visibleText(entry.domain))}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
								<span class="font-mono text-sm break-all">
									<UntrustedText text={entry.domain} />
								</span>
								<span class="text-text-secondary">
									{plural(entry.used, 'name')} in use. {entry.per_server} per server.
									{entry.enabled ? '' : 'Takes no new names.'}
								</span>
								{#if entry.reserved.length > 0}
									<span class="wrap-anywhere text-text-secondary">
										Also reserved: <UntrustedText text={entry.reserved.join(', ')} />
									</span>
								{/if}
							</div>
							<div class="flex flex-wrap items-center gap-2">
								<Switch
									checked={entry.enabled}
									disabled={busy === entry.id}
									aria-label="{shown} takes new names"
									onCheckedChange={(checked) => toggle(entry, checked)}
								/>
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
									Remove<span class="sr-only"> {shown}</span>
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
	bind:open={sharing}
	bind:errors
	title="Share a domain"
	action="Share domain"
	blocked={tokens?.length === 0 ? 'Add a Cloudflare token first.' : undefined}
	submit={add}
>
	<SelectField
		label="Cloudflare token"
		bind:value={credential}
		error={errors.credential_id}
		disabled={!tokens}
	>
		{#if !tokens}
			<option value="">Loading…</option>
		{/if}
		{#each tokens ?? [] as token (token.id)}
			<option value={token.id}>{visibleText(token.name)}</option>
		{/each}
	</SelectField>
	{#if credential}
		{#key credential}
			<ZoneField
				load={() => credentials.zones(credential)}
				bind:value={zone}
				error={errors.zone_id}
			/>
		{/key}
	{/if}
	{@render ruleFields()}
</FormDialog>

<FormDialog
	bind:open={editorOpen}
	bind:errors
	title="Edit {visibleText(editing?.domain ?? '')}"
	action="Save changes"
	submit={save}
>
	{@render ruleFields()}
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Stop sharing {visibleText(removing?.domain ?? '')}?"
	description="Nobody can make names on it any more. It has to have no names left."
	action="Remove domain"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	explain={(failure) =>
		failure.code === 'conflict'
			? 'Servers still have names on it. Remove those first.'
			: failure.message}
	onDone={() => {
		domains = domains?.filter((other) => other.id !== removing?.id);
		toast('Domain removed');
	}}
	focusAfter={() => heading}
/>
