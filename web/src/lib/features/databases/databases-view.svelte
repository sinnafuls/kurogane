<!--
	The databases page of design 14. It asks the panel through `api`, and for a password only
	when someone asks to see or copy it.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import DatabaseIcon from '@lucide/svelte/icons/database';
	import EllipsisIcon from '@lucide/svelte/icons/ellipsis';
	import PlusIcon from '@lucide/svelte/icons/plus';
	import RotateCwIcon from '@lucide/svelte/icons/rotate-cw';
	import { onMount, tick } from 'svelte';
	import { toast } from 'svelte-sonner';
	import { watching } from '#lib/api/accounts.js';
	import type { Database, DatabaseList, DatabasesApi } from '#lib/api/data.js';
	import type { Failure, Server } from '#lib/api/panel.js';
	import { copyText } from '#lib/clipboard.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import SelectField from '#lib/components/app/select-field.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button, buttonVariants } from '#lib/components/ui/button/index.js';
	import * as DropdownMenu from '#lib/components/ui/dropdown-menu/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { fileSize } from '#lib/features/files/format.js';
	import { pollWhileVisible, type Poller } from '#lib/poll.js';
	import DatabaseSql from './database-sql.svelte';

	interface Props {
		api: DatabasesApi;
		server: Server;
		isAdmin: boolean;
		/** Told of every refusal. */
		onFailure: (failure: Failure) => void;
	}

	let { api: calls, server, isAdmin, onFailure }: Props = $props();

	// svelte-ignore state_referenced_locally
	const api = watching(calls, onFailure);

	let list = $state.raw<DatabaseList>();
	let failure = $state.raw<Failure>();
	let stale = $state('');

	let openId = $state<string>();
	/** The password of the database whose details are open, once asked to be shown. */
	let password = $state<string>();
	let passwordProblem = $state('');

	let target = $state.raw<Database>();
	let creating = $state(false);
	let deleting = $state(false);
	let renewing = $state(false);
	let limiting = $state(false);

	let name = $state('');
	let note = $state('');
	let from = $state('%');
	let hostId = $state('');
	let typed = $state('');
	let limit = $state('');
	let errors = $state<Record<string, string>>({});

	let details = $state<HTMLElement | null>(null);
	let heading = $state<HTMLElement | null>(null);
	let poller: Poller | undefined;

	const mayWrite = $derived(server.permissions.includes('databases.write'));
	const maySee = $derived(server.permissions.includes('databases.password'));
	const offline = $derived(server.status.state === 'unknown');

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
			list?.items.some((database) => database.status === 'creating') ? 2000 : 30_000
		);
		return () => poller?.stop();
	});

	const items = $derived(list?.items ?? []);
	const opened = $derived(items.find((database) => database.id === openId));
	const full = $derived(!!list && items.length >= list.limit);
	const description = $derived.by(() => {
		if (!list) return 'MySQL and MariaDB databases for this server.';
		const hosts = [...new Set(items.map((database) => visibleText(database.host.name)))];
		const on = hosts.length > 0 ? ` On ${hosts.join(', ')}.` : '';
		return `${items.length} of ${list.limit} used.${on}`;
	});

	const hostPort = (database: Database) => {
		const { address, port } = database.host;
		// An IPv6 address needs brackets before a port.
		return `${address.includes(':') ? `[${address}]` : address}:${port}`;
	};
	const anywhere = (value: string) => (value === '%' ? 'Any address' : value);

	async function open(database: Database) {
		openId = database.id;
		password = undefined;
		passwordProblem = '';
		await tick();
		details?.focus();
	}

	/** Asks the panel for the password. It is kept only while these details are open. */
	async function fetchPassword(database: Database) {
		passwordProblem = '';
		const result = await api.password(database.id);
		if (result.ok) return result.data.password;
		passwordProblem =
			result.code === 'conflict' ? 'The password was lost. Make a new one.' : result.message;
		return undefined;
	}

	async function show() {
		const database = opened;
		if (!database) return;
		if (password !== undefined) {
			password = undefined;
			return;
		}
		const found = await fetchPassword(database);
		if (openId === database.id) password = found;
	}

	async function copyPassword() {
		if (!opened) return;
		const found = password ?? (await fetchPassword(opened));
		if (found !== undefined) await copyText(found, 'Password');
	}

	function openCreate() {
		name = '';
		note = '';
		from = '%';
		hostId = '';
		creating = true;
	}

	async function create() {
		const wrong: Record<string, string> = {};
		if (!/^[A-Za-z0-9_]{1,32}$/.test(name.trim())) {
			wrong.name = '1 to 32 letters, digits and underscores.';
		}
		if (!from.trim()) wrong.connect_from = 'Enter an address, or % for any.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.create({
			host_id: hostId || undefined,
			name: name.trim(),
			note: note.trim(),
			connect_from: from.trim()
		});
		if (result.ok) {
			toast('Database created');
			if (list) list = { ...list, items: [...list.items, result.data] };
			void open(result.data);
			poller?.now();
		}
		return result;
	}

	async function remove() {
		if (typed.trim() !== target?.name) {
			errors = { name: 'That is not the name of this database.' };
			return undefined;
		}
		const result = await api.remove(target.id, target.name);
		if (result.ok) {
			if (list) list = { ...list, items: list.items.filter((d) => d.id !== target?.id) };
			toast('Database deleted');
			poller?.now();
		}
		return result;
	}

	async function saveLimit() {
		const number = Number(limit.trim());
		if (!limit.trim() || !Number.isInteger(number) || number < 0 || number > 100) {
			errors = { limit: 'A whole number from 0 to 100.' };
			return undefined;
		}
		const result = await api.setLimit(number);
		if (result.ok) {
			if (list) list = { ...list, limit: result.data.limit };
			toast('Limit saved');
		}
		return result;
	}

	const label = 'mr-1.5 text-text-tertiary @3xl:sr-only';
	const columns = '@3xl:grid-cols-[minmax(0,2fr)_minmax(0,1.4fr)_6rem_minmax(0,1fr)_9rem]';
</script>

{#snippet actions()}
	{#if isAdmin}
		<Button
			variant="secondary"
			disabled={!list}
			onclick={() => {
				limit = String(list?.limit ?? '');
				limiting = true;
			}}
		>
			Change limit
		</Button>
	{/if}
	{#if mayWrite}
		<Button disabled={!list || full || list.hosts.length === 0} onclick={openCreate}>
			<PlusIcon aria-hidden="true" />New database
		</Button>
	{/if}
{/snippet}

{#snippet field(term: string, value: string, isAddress = false)}
	<div
		class="flex flex-wrap items-center gap-x-3 border-t border-border px-4 py-2.5 sm:flex-nowrap sm:px-5"
	>
		<dt class="w-full shrink-0 text-text-secondary sm:w-40">{term}</dt>
		<dd class="flex min-w-0 flex-1 items-center justify-between gap-2">
			<span class="min-w-0 font-mono break-all" data-private={isAddress ? true : undefined}>
				<UntrustedText text={value} />
			</span>
			<Button
				variant="ghost"
				size="icon"
				aria-label="Copy {term.toLowerCase()}"
				onclick={() => copyText(value, term)}
			>
				<CopyIcon aria-hidden="true" />
			</Button>
		</dd>
	</div>
{/snippet}

<div bind:this={heading} tabindex="-1" class="outline-none">
	<PageHeader title="Databases" {description} {actions} level={2} />
</div>

{#if offline}
	<Alert.Root>
		<Alert.Title>The node is offline</Alert.Title>
		<Alert.Description>
			Databases are on their own hosts and can still be managed.
		</Alert.Description>
	</Alert.Root>
{/if}
{#if list && list.hosts.length === 0 && mayWrite}
	<Alert.Root>
		<Alert.Title>No database host for this server</Alert.Title>
		<Alert.Description>
			{#if isAdmin}
				<a class="underline underline-offset-4" href={resolve('/(app)/admin/database-hosts')}>
					Add a database host
				</a> first.
			{:else}
				An admin has to set one up first.
			{/if}
		</Alert.Description>
	</Alert.Root>
{:else if full && mayWrite}
	<p class="text-[13px] text-text-secondary">The server has as many databases as it may.</p>
{/if}
{#if stale}
	<p class="text-[13px] text-warning" role="status">Could not refresh. {stale}</p>
{/if}

<LoadState
	what="databases"
	{failure}
	loading={!list}
	onRetry={() => {
		failure = undefined;
		poller?.now();
	}}
>
	{#if items.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><DatabaseIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h3>No databases</h3></Empty.Title>
				<Empty.Description>Plugins and mods can keep their data in one.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<div class="@container overflow-hidden rounded-lg border border-border bg-surface">
			<div
				class="hidden gap-4 border-b border-border px-4 py-2.5 text-xs text-text-secondary @3xl:grid {columns}"
				aria-hidden="true"
			>
				<span>Database</span><span>Username</span><span>Size</span><span>Connections from</span>
			</div>
			<ul aria-label="Databases">
				{#each items as database (database.id)}
					<li
						class="grid grid-cols-2 items-center gap-x-4 gap-y-3 border-b border-border px-4 py-3.5 text-[13px] last:border-0 {columns}"
					>
						<div class="col-span-2 flex min-w-0 flex-col @3xl:col-span-1">
							<span class="text-sm font-medium break-all">
								<UntrustedText text={database.name} />
							</span>
							<span class="text-xs wrap-anywhere text-text-secondary">
								<UntrustedText text={database.note} />
							</span>
						</div>
						<div class="col-span-2 min-w-0 font-mono break-all @3xl:col-span-1">
							<span class={label}>Username </span>{database.username}
						</div>
						<div class="font-mono">
							<span class={label}>Size </span>{database.size_bytes === null
								? 'Unknown'
								: fileSize(database.size_bytes)}
						</div>
						<div class="min-w-0 font-mono break-all text-text-secondary">
							<span class={label}>From </span>{anywhere(database.connect_from)}
						</div>
						<div class="col-span-2 flex items-center justify-end gap-2 @3xl:col-span-1">
							{#if database.status === 'creating'}
								<Pill tone="warning" label="Being created" />
							{:else}
								<Button
									variant="secondary"
									aria-expanded={openId === database.id}
									onclick={() => open(database)}
								>
									Details<span class="sr-only"> of {visibleText(database.name)}</span>
								</Button>
							{/if}
							{#if mayWrite}
								<DropdownMenu.Root>
									<DropdownMenu.Trigger
										aria-label="Actions for {visibleText(database.name)}"
										class={buttonVariants({ variant: 'ghost', size: 'icon' })}
									>
										<EllipsisIcon aria-hidden="true" />
									</DropdownMenu.Trigger>
									<DropdownMenu.Content align="end" class="min-w-40">
										<DropdownMenu.Item
											variant="destructive"
											onSelect={() => {
												target = database;
												typed = '';
												deleting = true;
											}}
										>
											Delete
										</DropdownMenu.Item>
									</DropdownMenu.Content>
								</DropdownMenu.Root>
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		</div>
	{/if}

	{#if opened}
		<section
			bind:this={details}
			tabindex="-1"
			aria-labelledby="database-details"
			class="scroll-mt-4 overflow-hidden rounded-lg border border-border bg-surface text-[13px] outline-none"
		>
			<div class="flex flex-wrap items-center justify-between gap-3 p-4 sm:px-5">
				<div class="flex min-w-0 flex-col gap-0.5">
					<h3 id="database-details" class="text-[15px] leading-[22px] font-semibold break-all">
						<UntrustedText text={opened.name} />
					</h3>
					<p class="text-text-secondary">Connection details for plugins and database clients.</p>
				</div>
				{#if maySee}
					<Button
						variant="secondary"
						onclick={() => {
							target = opened;
							renewing = true;
						}}
					>
						<RotateCwIcon aria-hidden="true" />New password
					</Button>
				{/if}
			</div>
			<dl>
				{@render field('Host', hostPort(opened), true)}
				{@render field('Database', opened.name)}
				{@render field('Username', opened.username)}
				<div
					class="flex flex-wrap items-center gap-x-3 border-t border-border px-4 py-2.5 sm:flex-nowrap sm:px-5"
				>
					<dt class="w-full shrink-0 text-text-secondary sm:w-40">Password</dt>
					<dd class="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-2">
						{#if !maySee}
							<span class="text-text-secondary">You may not see the password.</span>
						{:else}
							<span class="min-w-0 flex-1 font-mono break-all">
								{#if password !== undefined}
									{password}
								{:else}
									<span aria-hidden="true">••••••••••••••••</span>
									<span class="sr-only">Hidden</span>
								{/if}
							</span>
							<span class="flex gap-1">
								<Button variant="secondary" onclick={show}>
									{password === undefined ? 'Show' : 'Hide'}<span class="sr-only"> password</span>
								</Button>
								<Button
									variant="ghost"
									size="icon"
									aria-label="Copy password"
									onclick={copyPassword}
								>
									<CopyIcon aria-hidden="true" />
								</Button>
							</span>
						{/if}
						{#if passwordProblem}
							<span class="w-full text-danger" role="alert">{passwordProblem}</span>
						{/if}
					</dd>
				</div>
				{@render field('JDBC address', `jdbc:mysql://${hostPort(opened)}/${opened.name}`, true)}
			</dl>
			{#if maySee}
				{#key opened.id}
					<DatabaseSql api={calls} database={opened} {onFailure} onImported={() => poller?.now()} />
				{/key}
			{/if}
		</section>
	{/if}
</LoadState>

<FormDialog
	bind:open={creating}
	bind:errors
	title="New database"
	action="Create database"
	submit={create}
>
	<TextField
		label="Name"
		mono
		bind:value={name}
		error={errors.name}
		maxlength={32}
		hint="Letters, digits and underscores. The host adds a prefix for this server."
	/>
	<TextField label="Note (optional)" bind:value={note} error={errors.note} maxlength={100} />
	<TextField
		label="Connections from"
		mono
		bind:value={from}
		error={errors.connect_from}
		hint="% for any address, or an IPv4 address such as 172.18.0.%."
	/>
	{#if list && list.hosts.length > 1}
		<SelectField label="Host" bind:value={hostId} error={errors.host_id}>
			<option value="">Let the panel choose</option>
			{#each list.hosts as host (host.id)}
				<option value={host.id}>{visibleText(host.name)}</option>
			{/each}
		</SelectField>
	{/if}
</FormDialog>

<FormDialog
	bind:open={deleting}
	bind:errors
	title="Delete {visibleText(target?.name ?? '')}?"
	description="The database, everything in it and its user are removed from the host. This cannot be undone."
	action="Delete database"
	destructive
	submit={remove}
	focusAfter={() => heading}
>
	<TextField
		label="Type {visibleText(target?.name ?? '')} to confirm"
		mono
		bind:value={typed}
		error={errors.name}
	/>
</FormDialog>

<FormDialog
	bind:open={limiting}
	bind:errors
	title="Database limit"
	description="How many databases this server may have."
	action="Save"
	submit={saveLimit}
>
	<TextField
		label="Limit"
		type="number"
		bind:value={limit}
		error={errors.limit}
		hint="From 0 to 100."
	/>
</FormDialog>

<ConfirmDialog
	bind:open={renewing}
	title="Make a new password?"
	description="The old one stops working for new connections. Whatever uses this database needs the new one."
	action="New password"
	run={async () => {
		const id = target?.id ?? '';
		const result = await api.newPassword(id);
		if (result.ok && openId === id) {
			password = result.data.password;
			passwordProblem = '';
		}
		return result;
	}}
	onDone={() => toast('New password made')}
/>
