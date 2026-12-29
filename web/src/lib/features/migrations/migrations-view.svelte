<!--
	Copying servers from Pterodactyl, for admins: the connections, how their copies go, and the
	links for the accounts that were made. The panel shows those links only in the answer to a
	copy, so they are kept here until the admin is done with them.
-->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { CopyServers, Migration, MigrationsApi, PersonLink } from '#lib/api/admin.js';
	import type { Failure, Node, Result } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import LeaveGuard from '#lib/components/app/leave-guard.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Progress } from '#lib/components/ui/progress/index.js';
	import { pollWhileVisible } from '#lib/poll.js';
	import CopyField from '../sftp/copy-field.svelte';
	import ConnectForm from './connect-form.svelte';
	import CopyForm from './copy-form.svelte';

	interface Props {
		api: MigrationsApi;
		nodes: (signal?: AbortSignal) => Promise<Result<{ items: Node[] }>>;
		serverHref: (id: string) => string;
	}

	let { api, nodes: listNodes, serverHref }: Props = $props();

	const POLL_MS = 2000;
	/** States are asked for one by one after connecting. One that never comes is given up on. */
	const STATES_MS = 5 * 60_000;
	const words = {
		waiting: 'Waiting',
		copying: 'Copying',
		done: 'Copied',
		failed: 'Failed',
		cancelled: 'Cancelled'
	};

	let migrations = $state.raw<Migration[]>();
	let nodes = $state.raw<Node[]>([]);
	let failure = $state.raw<Failure>();
	/** Why what is shown may be out of date. */
	let stale = $state('');
	let links = $state.raw<PersonLink[]>([]);
	let sending = $state(0);
	let connecting = $state(false);
	let removing = $state.raw<Migration>();
	let confirming = $state(false);
	let linksPanel = $state<HTMLElement | null>(null);
	let connectButton = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function refresh() {
		request?.abort();
		const own = (request = new AbortController());
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) {
			migrations = result.data;
			stale = '';
			failure = undefined;
		} else if (migrations) stale = result.message;
		else failure = result;
	}

	async function loadNodes() {
		const result = await listNodes();
		if (result.ok) nodes = result.data.items;
		else stale = result.message;
	}

	function load() {
		failure = undefined;
		void refresh();
		void loadNodes();
	}

	onMount(() => {
		load();
		return () => request?.abort();
	});

	const underWay = (migration: Migration) =>
		migration.servers.some((item) => item.status === 'waiting' || item.status === 'copying');
	const busy = $derived(
		migrations?.some(
			(migration) =>
				underWay(migration) ||
				(Date.now() - Date.parse(migration.created_at) < STATES_MS &&
					migration.available.some((server) => !server.state && server.problems.length === 0))
		) ?? false
	);

	$effect(() => {
		if (!busy) return;
		const poller = pollWhileVisible(refresh, POLL_MS);
		return () => poller.stop();
	});

	async function copy(migrationId: string, body: CopyServers) {
		sending += 1;
		const result = await api.copy(migrationId, body);
		sending -= 1;
		if (result.ok && result.data.links.length > 0) {
			links = [...links, ...result.data.links];
			await tick();
			linksPanel?.focus();
		}
		void refresh();
		return result;
	}

	async function cancel(migration: Migration, itemId: string) {
		const result = await api.cancel(migration.id, itemId);
		if (!result.ok && result.code !== 'unauthenticated') toast.error(result.message);
		void refresh();
	}

	function summary(migration: Migration) {
		const count = (...statuses: string[]) =>
			migration.servers.filter((item) => statuses.includes(item.status)).length;
		return `${count('done')} copied, ${count('waiting', 'copying')} under way, ${count('failed')} failed.`;
	}
</script>

{#snippet actions()}
	{#if migrations?.length}
		<Button
			bind:ref={connectButton}
			variant="secondary"
			aria-expanded={connecting}
			onclick={() => (connecting = !connecting)}
		>
			Connect again
		</Button>
	{/if}
{/snippet}

<PageHeader
	title="Migration"
	description="Copy servers, with their files and people, from a Pterodactyl panel."
	{actions}
/>

{#if links.length > 0}
	<section
		bind:this={linksPanel}
		tabindex="-1"
		aria-labelledby="links-title"
		class="flex max-w-[560px] flex-col gap-3 rounded-lg border border-border-strong bg-surface p-4 sm:p-5"
	>
		<div class="flex flex-col gap-1">
			<h2 id="links-title" class="text-sm font-semibold">Accounts that were made</h2>
			<p class="text-[13px] leading-5 text-warning">
				These links are shown only this once. Copy each one and send it to its person, over a
				channel you trust: whoever opens a link first gets the account.
			</p>
		</div>
		<ul class="flex flex-col gap-3">
			{#each links as link, index (index)}
				<li class="flex flex-col gap-1 text-[13px]">
					<span class="wrap-anywhere">
						<span class="font-medium"><UntrustedText text={link.username} /></span>,
						<UntrustedText text={link.email} />
					</span>
					{#if link.url === null}
						<span class="text-text-secondary">The link was sent by email.</span>
					{:else}
						<CopyField label="Link for {visibleText(link.username)}" value={link.url} />
					{/if}
				</li>
			{/each}
		</ul>
		<div>
			<Button variant="secondary" onclick={() => (links = [])}>I have saved them</Button>
		</div>
	</section>
{/if}

<LoadState what="migrations" {failure} loading={!migrations} onRetry={load}>
	{#if stale}
		<p class="text-[13px] text-warning wrap-anywhere" role="status">
			What is shown may be out of date. {stale}
		</p>
	{/if}

	{#if migrations?.length === 0 || connecting}
		<ConnectForm
			{api}
			onConnected={() => {
				connecting = false;
				void refresh();
				void loadNodes();
			}}
		/>
	{/if}

	{#each migrations ?? [] as migration, index (migration.id)}
		<section
			aria-labelledby="migration-{migration.id}"
			class={[
				'flex flex-col gap-4',
				// The page header has a line of its own.
				(index > 0 || connecting) && 'border-t border-border pt-4'
			]}
		>
			<div class="flex flex-wrap items-center justify-between gap-3">
				<h2 id="migration-{migration.id}" class="min-w-0 text-sm font-semibold wrap-anywhere">
					<UntrustedText text={migration.url} />
				</h2>
				<Button
					variant="destructive"
					onclick={() => {
						removing = migration;
						confirming = true;
					}}
				>
					Forget<span class="sr-only"> {visibleText(migration.url)}</span>
				</Button>
			</div>

			{#if migration.servers.length > 0}
				<h3 class="text-[13px] font-medium">Copies</h3>
				<p class="sr-only" role="status">{summary(migration)}</p>
				<ul class="overflow-hidden rounded-lg border border-border bg-surface">
					{#each migration.servers as item (item.id)}
						{const shown = $derived(visibleText(item.name))}
						<li class="flex flex-col gap-2 border-b border-border px-4 py-3 last:border-0 sm:px-5">
							<div class="flex flex-wrap items-center justify-between gap-3">
								<div class="flex min-w-0 flex-col gap-0.5 text-[13px]">
									<span class="font-medium wrap-anywhere">
										<UntrustedText text={item.name} />
									</span>
									<span class={item.status === 'failed' ? 'text-danger' : 'text-text-secondary'}>
										{words[item.status]}{item.status === 'copying' ? `, ${item.progress}%` : ''}
									</span>
								</div>
								{#if item.status === 'waiting' || item.status === 'copying'}
									<Button variant="secondary" onclick={() => cancel(migration, item.id)}>
										Cancel<span class="sr-only"> copying {shown}</span>
									</Button>
								{:else if item.status === 'done' && item.server_id}
									<Button variant="secondary" href={serverHref(item.server_id)}>
										Open<span class="sr-only"> {shown}</span>
									</Button>
								{/if}
							</div>
							{#if item.status === 'copying'}
								<Progress value={item.progress} aria-label="Copying {shown}" />
							{/if}
							{#if item.error}
								<p class="text-[13px] text-danger wrap-anywhere">
									<UntrustedText text={item.error} />
								</p>
							{/if}
							{#if item.notes.length > 0}
								<details class="text-[13px] text-text-secondary">
									<summary class="cursor-pointer">
										Notes ({item.notes.length})<span class="sr-only"> on {shown}</span>
									</summary>
									<ul class="list-disc pl-5">
										{#each item.notes as note, index (index)}
											<li class="wrap-anywhere"><UntrustedText text={note} /></li>
										{/each}
									</ul>
								</details>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}

			{#if migration.connected}
				<CopyForm {api} {migration} {nodes} send={(body) => copy(migration.id, body)} />
			{:else}
				<Alert.Root>
					<Alert.Description class="text-text">
						The key and the password are not held any more. Connect again to copy more servers.
					</Alert.Description>
				</Alert.Root>
			{/if}
		</section>
	{/each}
</LoadState>

<ConfirmDialog
	bind:open={confirming}
	title="Forget {visibleText(removing?.url ?? '')}?"
	description="The key, the password and the list of copies are forgotten. Copied servers stay."
	action="Forget"
	run={async () => {
		const result = await api.remove(removing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		migrations = migrations?.filter((other) => other.id !== removing?.id);
		void refresh();
		toast('Forgotten');
	}}
	focusAfter={() => connectButton ?? document.querySelector<HTMLElement>('main input')}
/>

<LeaveGuard
	when={sending > 0 || links.some((link) => link.url !== null)}
	title="Leave and lose the links?"
>
	The links for the new accounts are shown only here, and only this once.
</LeaveGuard>
