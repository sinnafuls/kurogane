<!-- How to reach this server over SFTP, and the person's password for it. -->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import { tick, untrack } from 'svelte';
	import type { FilesApi, SftpDetails } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { fullTime } from './format.js';

	interface Props {
		open: boolean;
		api: FilesApi;
		onFailure: (failure: Failure) => void;
	}

	let { open = $bindable(false), api, onFailure }: Props = $props();

	let details = $state.raw<SftpDetails>();
	/** Held only while the dialog is open: the panel cannot show it again. */
	let password = $state('');
	let confirming = $state<'replace' | 'delete'>();
	let pending = $state(false);
	/** While a password is being made the dialog stays: it is shown once, in that answer. */
	let making = $state(false);
	let message = $state('');
	let section = $state<HTMLElement | null>(null);

	/** Buttons here replace one another, so focus is put on the next one by hand. */
	async function focusOn(selector: string) {
		await tick();
		section?.querySelector<HTMLElement>(selector)?.focus();
	}

	async function ask(what: 'replace' | 'delete') {
		confirming = what;
		await focusOn('[data-focus="cancel"]');
	}

	async function cancel() {
		const what = confirming;
		confirming = undefined;
		await focusOn(`[data-focus="${what}"]`);
	}

	function failed(failure: Failure) {
		message = failure.message;
		onFailure(failure);
	}

	async function load() {
		message = '';
		const result = await api.sftp();
		if (result.ok) details = result.data;
		else failed(result);
	}

	$effect(() => {
		const shown = open;
		untrack(() => {
			details = undefined;
			password = '';
			confirming = undefined;
			pending = false;
			making = false;
			if (shown) void load();
		});
	});

	async function make() {
		const replacing = Boolean(details?.password_created_at);
		pending = true;
		making = true;
		message = '';
		const result = await api.createPassword();
		pending = false;
		making = false;
		if (!open) return;
		confirming = undefined;
		if (!result.ok) {
			failed(result);
			// No answer, or one that does not say: the panel may have done it all the same.
			if (result.status < 300 || result.status >= 500) {
				message = `The panel did not confirm it. Your password may have been ${
					replacing ? 'replaced' : 'made'
				}, so make a new one.`;
			}
			await focusOn('[data-focus="replace"], [data-focus="make"]');
			return;
		}
		password = result.data.password;
		if (details) details = { ...details, password_created_at: new Date().toISOString() };
		await focusOn('[aria-label="Copy password"]');
	}

	async function remove() {
		pending = true;
		message = '';
		const result = await api.deletePassword();
		pending = false;
		if (!open) return;
		confirming = undefined;
		if (!result.ok) {
			failed(result);
			await focusOn('[data-focus="delete"]');
			return;
		}
		password = '';
		if (details) details = { ...details, password_created_at: null };
		await focusOn('[data-focus="make"]');
	}

	const rows = $derived(
		details
			? [
					{ label: 'Host', value: details.host },
					{ label: 'Port', value: details.port === null ? null : String(details.port) },
					{ label: 'Username', value: details.username },
					{ label: 'Host key fingerprint', value: details.host_key_fingerprint }
				]
			: []
	);
</script>

{#snippet field(label: string, value: string)}
	<div class="flex items-center gap-2">
		<code
			class="min-w-0 flex-1 rounded-md border border-border bg-well px-2.5 py-1.5 font-mono text-xs break-all"
		>
			{value}
		</code>
		<Button
			variant="outline"
			size="icon"
			aria-label="Copy {label.toLowerCase()}"
			onclick={() => copyText(value, label)}
		>
			<CopyIcon aria-hidden="true" />
		</Button>
	</div>
{/snippet}

<Dialog.Root
	bind:open={
		() => open,
		(value) => {
			if (value || !making) open = value;
		}
	}
>
	<Dialog.Content class="max-h-[calc(100svh-2rem)] overflow-y-auto">
		<Dialog.Header>
			<Dialog.Title>SFTP details</Dialog.Title>
			<Dialog.Description>
				Connect with any SFTP program. Your account password does not work here.
			</Dialog.Description>
		</Dialog.Header>

		{#if message}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{message}</Alert.Description>
			</Alert.Root>
		{/if}

		{#if !details}
			{#if message}
				<Button variant="secondary" onclick={load}>Retry</Button>
			{:else}
				<div class="flex flex-col gap-3" aria-busy="true">
					<span class="sr-only">Loading the SFTP details</span>
					{#each [0, 1, 2, 3] as row (row)}<Skeleton class="h-9" />{/each}
				</div>
			{/if}
		{:else}
			{#if details.port === null}
				<p class="text-[13px] text-warning">This server's node offers no SFTP at the moment.</p>
			{/if}
			<dl class="flex flex-col gap-2.5">
				{#each rows as row (row.label)}
					{#if row.value !== null}
						<div class="flex flex-col gap-1">
							<dt class="text-xs text-text-secondary">{row.label}</dt>
							<dd>{@render field(row.label, row.value)}</dd>
						</div>
					{/if}
				{/each}
			</dl>

			<div bind:this={section} class="flex flex-col gap-2 border-t border-border pt-3">
				<h3 class="text-xs text-text-secondary">Password</h3>
				{#if password}
					{@render field('Password', password)}
					<p class="text-xs text-warning" role="status">Copy it now. It is not shown again.</p>
				{:else}
					<p class="text-[13px]">
						{details.password_created_at
							? `Made ${fullTime.format(Date.parse(details.password_created_at))}. It cannot be shown again.`
							: 'You have no password for this server.'}
					</p>
				{/if}
				{#if confirming}
					<p class="text-[13px] text-text-secondary" role="alert">
						{confirming === 'replace'
							? 'The old password stops working'
							: 'SFTP sign-in stops working'}
						and open SFTP sessions end.
					</p>
					<div class="flex flex-wrap gap-2">
						<Button
							variant="destructive"
							loading={pending}
							onclick={confirming === 'replace' ? make : remove}
						>
							{confirming === 'replace' ? 'Replace password' : 'Delete password'}
						</Button>
						<Button variant="outline" data-focus="cancel" disabled={pending} onclick={cancel}>
							Cancel
						</Button>
					</div>
				{:else if details.password_created_at}
					<div class="flex flex-wrap gap-2">
						<Button variant="secondary" data-focus="replace" onclick={() => ask('replace')}>
							Replace password
						</Button>
						<Button variant="ghost" data-focus="delete" onclick={() => ask('delete')}>
							Delete password
						</Button>
					</div>
				{:else}
					<div>
						<Button data-focus="make" loading={pending} onclick={make}>Make password</Button>
					</div>
				{/if}
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>
