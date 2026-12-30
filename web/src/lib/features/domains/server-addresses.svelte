<!--
	The friendly addresses of a server, on its network page: the names players can use instead
	of an IP address and port.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type {
		DomainKind,
		ServerDomain,
		ServerDomains,
		ServerDomainsApi
	} from '#lib/api/domains.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import Pill, { type Tone } from '#lib/components/app/pill.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import ZoneField from './zone-field.svelte';

	interface Props {
		api: ServerDomainsApi;
		server: Server;
		username: string;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, username, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	const uid = $props.id();

	let list = $state.raw<ServerDomains>();
	let failure = $state.raw<Failure>();
	let stale = $state('');

	let adding = $state(false);
	let removing = $state.raw<ServerDomain>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	/** `s:` and a shared domain, or `o:` and one of the person's own tokens. */
	let choice = $state('');
	let zone = $state('');
	let name = $state('');
	let kind = $state<string>('address');
	let target = $state('');
	let errors = $state<Record<string, string>>({});

	let poller: Poller | undefined;

	const mayWrite = $derived(server.permissions.includes('network.write'));
	const minecraft = $derived(server.template.capabilities.includes('minecraft-java'));
	const own = $derived(choice.startsWith('o:'));
	const chosen = $derived(choice.slice(2));
	const shared = $derived(list?.shared.find((domain) => domain.id === chosen));
	const free = $derived(list?.shared.find((domain) => domain.used < domain.limit));
	const offered = $derived(!!list && list.shared.length + list.own.length > 0);

	/** Whoever's token made a name may always remove it. Only they can have made it. */
	const mayRemove = (domain: ServerDomain) =>
		mayWrite || (!domain.shared && domain.created_by === username);

	const states: Record<ServerDomain['status'], { tone: Tone; label: string }> = {
		active: { tone: 'running', label: 'Active' },
		updating: { tone: 'warning', label: 'Updating' },
		failed: { tone: 'danger', label: 'Failed' }
	};

	async function load(signal?: AbortSignal) {
		const result = await api.list(signal);
		if (signal?.aborted) return;
		if (result.ok) {
			list = result.data;
			failure = undefined;
			stale = '';
		} else if (list) stale = result.message;
		else failure = result;
	}

	onMount(() => {
		poller = pollWhileVisible(load, () =>
			list?.items.some((domain) => domain.status === 'updating') ? 3000 : 30_000
		);
		return () => poller?.stop();
	});

	function open() {
		choice = free ? `s:${free.id}` : list?.own[0] ? `o:${list.own[0].id}` : '';
		zone = '';
		name = '';
		kind = minecraft ? 'minecraft' : 'address';
		target = '';
		adding = true;
	}

	async function add() {
		const wrong: Record<string, string> = {};
		if (!choice) wrong.domain_id = 'Choose a domain.';
		if (own && !zone) wrong.zone_id = 'Choose a domain.';
		if (!own && !name.trim()) wrong.name = 'Enter a name.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const body = { name: name.trim(), kind: kind as DomainKind };
		const result = await api.create(
			own
				? { ...body, credential_id: chosen, zone_id: zone, target: target.trim() || null }
				: { ...body, domain_id: chosen }
		);
		if (result.ok) {
			toast('Address added');
			poller?.now();
		} else if (result.code === 'name_taken') result.fields.name ??= 'That name is taken.';
		return result;
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
		<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
			<h3
				bind:this={heading}
				id="{uid}-title"
				tabindex="-1"
				class="text-[15px] leading-[22px] font-semibold outline-none"
			>
				Friendly addresses
			</h3>
			<p class="text-[13px] text-text-secondary">
				Players can join with a name instead of an IP address. A record shows the node’s IP address
				to everyone, and players of games other than Minecraft Java still have to enter a port that
				is not the game’s usual one.
			</p>
		</div>
		{#if mayWrite}
			<Button disabled={!offered} onclick={open}>
				<PlusIcon aria-hidden="true" />Add address
			</Button>
		{/if}
	</div>

	{#if mayWrite && list && !offered}
		<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
			No domain is shared on this panel. You can use your own with a Cloudflare token added on your
			<a class="underline" href={resolve('/(app)/account')}>account page</a>.
		</p>
	{/if}
	{#if stale}
		<p class="border-t border-border px-4 py-2 text-[13px] text-warning sm:px-5" role="status">
			Could not refresh. {stale}
		</p>
	{/if}

	<div class={failure || !list ? 'border-t border-border p-4' : ''}>
		<LoadState
			what="addresses"
			{failure}
			loading={!list}
			onRetry={() => {
				failure = undefined;
				poller?.now();
			}}
		>
			{#if list?.items.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No friendly address yet.
				</p>
			{:else}
				<ul aria-label="Friendly addresses">
					{#each list?.items ?? [] as domain (domain.id)}
						{const shown = $derived(visibleText(domain.address))}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5 text-[13px]">
								<span class="flex min-w-0 items-center gap-1">
									<span class="min-w-0 font-mono text-sm break-all" data-private>
										<UntrustedText text={domain.address} />
									</span>
									<Button
										variant="ghost"
										size="icon"
										aria-label="Copy {shown}"
										onclick={() => copyText(domain.address, 'Address')}
									>
										<CopyIcon aria-hidden="true" />
									</Button>
								</span>
								<span class="wrap-anywhere text-text-secondary">
									{domain.kind === 'minecraft' ? 'Minecraft, no port needed' : 'Address'}. Leads to
									{#if domain.target}
										<span data-private><UntrustedText text={domain.target} /></span>.
									{:else}
										the server’s node.
									{/if}
								</span>
								{#if domain.problem}
									<span class={['wrap-anywhere', domain.status === 'failed' && 'text-danger']}>
										<UntrustedText text={domain.problem} />
									</span>
								{/if}
							</div>
							<div class="flex flex-wrap items-center gap-2">
								<Pill {...states[domain.status]} />
								{#if mayRemove(domain)}
									<Button
										variant="destructive"
										onclick={() => {
											removing = domain;
											confirming = true;
										}}
									>
										Remove<span class="sr-only"> {shown}</span>
									</Button>
								{/if}
							</div>
						</li>
					{/each}
				</ul>
			{/if}
		</LoadState>
	</div>
</section>

<FormDialog bind:open={adding} bind:errors title="Add address" action="Add address" submit={add}>
	<SelectField
		label="Domain"
		bind:value={choice}
		error={errors.domain_id ?? errors.credential_id}
		hint={shared ? `This server uses ${shared.used} of ${shared.limit} names on it.` : undefined}
	>
		{#if !choice}
			<option value="">Choose a domain</option>
		{/if}
		{#if list?.shared.length}
			<optgroup label="Shared domains">
				{#each list.shared as domain (domain.id)}
					<option value="s:{domain.id}" disabled={domain.used >= domain.limit}>
						{visibleText(domain.domain)}{domain.used >= domain.limit ? ' (no name left)' : ''}
					</option>
				{/each}
			</optgroup>
		{/if}
		{#if list?.own.length}
			<optgroup label="With your own token">
				{#each list.own as token (token.id)}
					<option value="o:{token.id}">{visibleText(token.name)}</option>
				{/each}
			</optgroup>
		{/if}
	</SelectField>
	{#if own}
		{#key chosen}
			<ZoneField load={() => api.zones(chosen)} bind:value={zone} error={errors.zone_id} />
		{/key}
	{/if}
	<TextField
		label={own ? 'Name (optional)' : 'Name'}
		mono
		bind:value={name}
		error={errors.name}
		maxlength={253}
		hint={own
			? 'Leave this empty to use the domain itself.'
			: shared && `.${visibleText(shared.domain)} is added to it.`}
	/>
	{#if minecraft}
		<SelectField label="Kind" bind:value={kind} error={errors.kind}>
			<option value="minecraft">Minecraft: players need no port</option>
			<option value="address">Address: players add the port</option>
		</SelectField>
	{/if}
	{#if own}
		<TextField
			label="Target (optional)"
			mono
			bind:value={target}
			error={errors.target}
			hint="An IP address or host name. Empty for the server’s node."
		/>
	{/if}
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Remove {visibleText(removing?.hostname ?? '')}?"
	description="Its records are removed from Cloudflare, and players can no longer join with it."
	action="Remove address"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		if (list) {
			list = { ...list, items: list.items.filter((domain) => domain.id !== removing?.id) };
		}
		poller?.now();
		toast('Address removed');
	}}
	focusAfter={() => heading}
/>
