<!--
	The account page of design 25: how the person signs in, their API keys and their sessions.
	It asks the panel through `api` and holds what it gets only while it is on the screen.
-->
<script lang="ts">
	import PlusIcon from '@lucide/svelte/icons/plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Account, AccountApi, ApiKey, Session } from '#lib/api/accounts.js';
	import type { User } from '#lib/api/client.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import Pill from '#lib/components/app/pill.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { permissionSummary } from '#lib/features/permissions/permissions.js';
	import { plural } from '#lib/features/templates/api.js';
	import { ago, describeAgent, longDate } from '#lib/time.js';
	import ApiKeyDialog from './api-key-dialog.svelte';
	import ChangePasswordDialog from './change-password-dialog.svelte';
	import TwoFactorDialog from './two-factor-dialog.svelte';

	interface Props {
		api: AccountApi;
		user: User;
		/**
		 * Whether the dialogs behind the buttons exist: changing the password, two-factor, making
		 * and revoking keys. Without them the page shows and ends sessions only.
		 */
		dialogs?: boolean;
	}

	let { api, user, dialogs = true }: Props = $props();

	const uid = $props.id();

	let account = $state.raw<Account>();
	let keys = $state.raw<ApiKey[]>([]);
	let sessions = $state.raw<Session[]>([]);
	let status = $state<'loading' | 'ready' | 'error'>('loading');
	let failure = $state('');
	let now = $state(Date.now());

	let changingPassword = $state(false);
	let managingTwoFactor = $state(false);
	let makingKey = $state(false);
	let revoking = $state.raw<ApiKey>();
	let confirmingRevoke = $state(false);
	let endingOthers = $state(false);
	/** The session being ended, so that its button spins. */
	let ending = $state<string>();

	let keysHeading = $state<HTMLElement | null>(null);
	let sessionsHeading = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function load(quiet = false) {
		request?.abort();
		const own = (request = new AbortController());
		if (!quiet) status = 'loading';
		const [me, mine, open] = await Promise.all([
			api.account(own.signal),
			api.apiKeys(own.signal),
			api.sessions(own.signal)
		]);
		if (own.signal.aborted) return;
		const failed = [me, mine, open].find((result) => !result.ok);
		if (failed && !failed.ok) {
			// A quiet reload that fails leaves what is on the screen.
			if (!quiet) {
				failure = failed.message;
				status = 'error';
			}
			return;
		}
		if (me.ok) account = me.data;
		if (mine.ok) keys = mine.data;
		if (open.ok) sessions = open.data;
		now = Date.now();
		status = 'ready';
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	const others = $derived(sessions.filter((session) => !session.current).length);

	function keySummary(key: ApiKey): string {
		const parts = [
			key.server_ids === null ? 'All servers' : plural(key.server_ids.length, 'server'),
			key.admin ? 'Admin access' : '',
			permissionSummary(key.permissions),
			key.last_used_at ? `Used ${ago(Date.parse(key.last_used_at), now)}` : 'Never used'
		];
		if (key.expires_at) {
			const at = Date.parse(key.expires_at);
			parts.push(`${at <= now ? 'Expired' : 'Expires'} ${longDate(at, now)}`);
		}
		return parts.filter(Boolean).join('. ') + '.';
	}

	function askRevoke(key: ApiKey) {
		revoking = key;
		confirmingRevoke = true;
	}

	async function endSession(session: Session) {
		if (ending) return;
		ending = session.id;
		const result = await api.endSession(session.id);
		ending = undefined;
		// One that is gone already is as good as ended.
		if (result.ok || result.code === 'not_found') {
			sessions = sessions.filter((other) => other.id !== session.id);
			toast('Session signed out');
			sessionsHeading?.focus();
		} else toast.error(`Could not sign that session out. ${result.message}`);
	}

	const card = 'overflow-hidden rounded-lg border border-border bg-surface';
	const cardHead = 'flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5';
	const row =
		'flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5';
	const text = 'flex min-w-0 flex-1 basis-56 flex-col gap-0.5';
	const title = 'text-[15px] leading-[22px] font-semibold outline-none';
	const sub = 'text-[13px] text-text-secondary';
</script>

{#snippet placeholder(rows: number)}
	{#each { length: rows }, index (index)}
		<div class={row} aria-hidden="true">
			<div class="flex flex-col gap-2">
				<Skeleton class="h-3.5 w-40" />
				<Skeleton class="h-3 w-56 max-w-full" />
			</div>
		</div>
	{/each}
{/snippet}

<div class="mx-auto flex w-full max-w-[832px] flex-col gap-6">
	<PageHeader title="Account" description="Signed in as {user.username}." />

	{#if status === 'error'}
		<div
			class="flex flex-col items-center gap-3 rounded-lg border border-border bg-surface p-8 text-center"
			role="alert"
		>
			<h2 class="text-sm font-medium">Could not load your account</h2>
			<p class={sub}>{failure}</p>
			<Button variant="secondary" onclick={() => load()}>Retry</Button>
		</div>
	{:else}
		{#if status === 'loading'}
			<span class="sr-only" role="status">Loading your account</span>
		{/if}

		<section aria-labelledby="{uid}-sign-in" class={card} aria-busy={status === 'loading'}>
			<div class={cardHead}>
				<h2 id="{uid}-sign-in" class={title}>Sign-in</h2>
			</div>
			{#if !account}
				{@render placeholder(2)}
			{:else}
				<div class={row}>
					<div class={text}>
						<span class="font-medium">Password</span>
						<span class={sub}>
							Last changed {longDate(Date.parse(account.password_changed_at), now)}
						</span>
					</div>
					{#if dialogs}
						<Button variant="secondary" onclick={() => (changingPassword = true)}>
							Change password
						</Button>
					{/if}
				</div>
				<div class={row}>
					<div class={text}>
						<span class="font-medium">Two-factor authentication</span>
						<span class={sub}>
							{#if account.two_factor}
								Authenticator app. {plural(account.recovery_codes_left, 'recovery code')} left.
							{:else}
								Your password alone signs you in.
							{/if}
						</span>
					</div>
					<div class="flex items-center gap-2">
						<Pill
							tone={account.two_factor ? 'running' : 'neutral'}
							label={account.two_factor ? 'On' : 'Off'}
						/>
						{#if dialogs}
							<Button variant="secondary" onclick={() => (managingTwoFactor = true)}>
								{account.two_factor ? 'Manage' : 'Set up'}
								<span class="sr-only">two-factor authentication</span>
							</Button>
						{/if}
					</div>
				</div>
			{/if}
		</section>

		<section aria-labelledby="{uid}-keys" class={card} aria-busy={status === 'loading'}>
			<div class={cardHead}>
				<div class="flex min-w-0 flex-col gap-0.5">
					<h2 bind:this={keysHeading} id="{uid}-keys" tabindex="-1" class={title}>API keys</h2>
					<p class={sub}>Use these with your own scripts and programs.</p>
				</div>
				{#if dialogs}
					<Button disabled={status !== 'ready'} onclick={() => (makingKey = true)}>
						<PlusIcon aria-hidden="true" />New API key
					</Button>
				{/if}
			</div>
			{#if status === 'loading'}
				{@render placeholder(2)}
			{:else if keys.length === 0}
				<p class="{row} {sub}">
					No keys yet. A key lets a program use the servers you can use, without your password.
				</p>
			{:else}
				<ul>
					{#each keys as key (key.id)}
						<li class={row}>
							<div class={text}>
								<span class="font-medium wrap-anywhere"><UntrustedText text={key.name} /></span>
								<span class={sub}>
									<span class="font-mono">{key.prefix}…</span>
									<span class="ml-1.5">{keySummary(key)}</span>
								</span>
							</div>
							{#if dialogs}
								<Button variant="destructive" onclick={() => askRevoke(key)}>
									Revoke
									<span class="sr-only">{visibleText(key.name)}</span>
								</Button>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		<section aria-labelledby="{uid}-sessions" class={card} aria-busy={status === 'loading'}>
			<div class={cardHead}>
				<h2 bind:this={sessionsHeading} id="{uid}-sessions" tabindex="-1" class={title}>
					Active sessions
				</h2>
				{#if dialogs && others > 1}
					<Button variant="secondary" onclick={() => (endingOthers = true)}>
						Sign out all others
					</Button>
				{/if}
			</div>
			{#if status === 'loading'}
				{@render placeholder(2)}
			{:else}
				<ul>
					{#each sessions as session (session.id)}
						<li class={row}>
							<div class={text}>
								<span class="font-medium">
									{describeAgent(session.user_agent) || 'Unknown browser'}
								</span>
								<span class={sub}>
									{#if session.current}
										This session.
									{:else}
										Last active {ago(Date.parse(session.last_seen_at), now)}.
									{/if}
									<span class="break-all">{session.ip}</span>
								</span>
							</div>
							{#if session.current}
								<Pill tone="running" label="Active now" />
							{:else}
								<Button
									variant="secondary"
									loading={ending === session.id}
									disabled={ending !== undefined && ending !== session.id}
									onclick={() => endSession(session)}
								>
									Sign out
									<span class="sr-only">
										{describeAgent(session.user_agent) || 'unknown browser'}, {session.ip}
									</span>
								</Button>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</section>
	{/if}
</div>

{#if dialogs}
	<ChangePasswordDialog
		bind:open={changingPassword}
		{api}
		username={user.username}
		onChanged={() => load(true)}
	/>
	<TwoFactorDialog bind:open={managingTwoFactor} {account} {api} onChanged={() => load(true)} />
	<ApiKeyDialog
		bind:open={makingKey}
		{api}
		isAdmin={user.is_admin}
		onCreated={(key) => (keys = [key, ...keys])}
	/>
	<ConfirmDialog
		bind:open={confirmingRevoke}
		title="Revoke {visibleText(revoking?.name ?? '')}?"
		description="Whatever uses this key stops working at once, and a console it has open closes within seconds. This cannot be undone."
		action="Revoke key"
		run={async () => {
			const result = await api.revokeApiKey(revoking?.id ?? '');
			// One that is gone already is as good as revoked.
			return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
		}}
		onDone={() => {
			keys = keys.filter((key) => key.id !== revoking?.id);
			toast('Key revoked');
		}}
		focusAfter={() => keysHeading}
	/>
	<ConfirmDialog
		bind:open={endingOthers}
		title="Sign out all other sessions?"
		description="Every browser but this one has to sign in again. API keys keep working."
		action="Sign out others"
		run={() => api.endOtherSessions()}
		onDone={() => {
			sessions = sessions.filter((session) => session.current);
			toast('Other sessions signed out');
		}}
		focusAfter={() => sessionsHeading}
	/>
{/if}
