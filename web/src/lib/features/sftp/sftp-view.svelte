<!--
	The body of a server's SFTP page: what to connect to, and the person's password for this
	server. A password is held only in memory, and never goes into the address or storage.
-->
<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import EyeIcon from '@lucide/svelte/icons/eye';
	import EyeOffIcon from '@lucide/svelte/icons/eye-off';
	import LockIcon from '@lucide/svelte/icons/lock';
	import ServerOffIcon from '@lucide/svelte/icons/server-off';
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { SftpApi } from '#lib/api/files.js';
	import type { Failure } from '#lib/api/panel.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import * as AlertDialog from '#lib/components/ui/alert-dialog/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import * as InputGroup from '#lib/components/ui/input-group/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import { fullTime } from '#lib/features/files/format.js';
	import { MAX_PASSWORD, MIN_PASSWORD, passwordProblem, SftpAccess } from './access.svelte.js';
	import CopyField from './copy-field.svelte';

	interface Props {
		api: SftpApi;
		/** Why nothing can connect. A suspended server lets in admins only, so say it for others. */
		blocked?: 'offline' | 'suspended';
		onFailure: (failure: Failure) => void;
	}

	let { api, blocked, onFailure }: Props = $props();

	const uid = $props.id();

	let region = $state<HTMLElement | null>(null);
	let input = $state<HTMLInputElement | null>(null);
	/** The password being typed. Emptied once it is set. */
	let own = $state('');
	let shown = $state(false);
	let fieldError = $state('');
	/** A failure is told beside what was last used. */
	let fromForm = $state(false);

	async function focus(selector: string) {
		await tick();
		region?.querySelector<HTMLElement>(selector)?.focus();
	}

	const access = new SftpAccess({
		api: () => api,
		focus,
		onFailure: (failure) => onFailure(failure)
	});

	const suspended = $derived(blocked === 'suspended');

	$effect(() => {
		void api;
		const skip = suspended;
		untrack(() => {
			access.reset();
			own = '';
			shown = false;
			fieldError = '';
			if (!skip) void access.load();
		});
		return () => access.reset();
	});

	const isSet = $derived(Boolean(access.details?.password_created_at));

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (access.pending || access.confirming === 'set') return;
		fromForm = true;
		access.message = '';
		fieldError = passwordProblem(own) ?? '';
		if (fieldError) return void input?.focus();
		if (isSet) await access.ask('set');
		else await set();
	}

	async function set() {
		fromForm = true;
		fieldError = passwordProblem(own) ?? '';
		if (fieldError) {
			access.confirming = undefined;
			await tick();
			return void input?.focus();
		}
		const result = await access.set(own);
		if (!result) return;
		if (result.ok) {
			own = '';
			shown = false;
			toast('Password set');
			await focus('[data-focus="status"]');
			return;
		}
		fieldError = result.fields.password ?? '';
		if (fieldError) {
			await tick();
			input?.focus();
		} else await focus('[data-focus="set"]');
	}

	function make() {
		fromForm = false;
		void access.make();
	}

	function other(what: 'replace' | 'delete') {
		fromForm = false;
		access.message = '';
		void access.ask(what);
	}

	/** Where the person was going while a password was on its way. */
	let leaving = $state.raw<URL>();
	let leaveAnyway = false;

	beforeNavigate((navigation) => {
		if (!access.making || leaveAnyway) return;
		navigation.cancel();
		// Closing or reloading the tab gets the browser's own question.
		if (!navigation.willUnload && navigation.to) leaving = navigation.to.url;
	});

	async function leave() {
		const to = leaving;
		leaving = undefined;
		if (!to) return;
		leaveAnyway = true;
		try {
			// eslint-disable-next-line svelte/no-navigation-without-resolve
			await goto(to);
		} finally {
			leaveAnyway = false;
		}
	}

	// The password arrived while the question was open: there is nothing left to lose but it.
	$effect(() => {
		if (!access.making) leaving = undefined;
	});
</script>

{#snippet failure()}
	{#if access.message}
		<Alert.Root variant="destructive">
			<Alert.Description class="text-text">{access.message}</Alert.Description>
		</Alert.Root>
	{/if}
{/snippet}

{#snippet confirm(warning: string, action: string, run: () => void)}
	<p class="text-[13px] text-text-secondary" role="alert">{warning} and open SFTP sessions end.</p>
	<div class="flex flex-wrap gap-2">
		<Button variant="destructive" loading={access.pending} onclick={run}>{action}</Button>
		<Button
			variant="outline"
			data-focus="cancel"
			disabled={access.pending}
			onclick={() => access.cancel()}
		>
			Cancel
		</Button>
	</div>
{/snippet}

<div bind:this={region} class="flex flex-col gap-4 p-4 md:px-6 md:pt-4 md:pb-6">
	{#if blocked === 'suspended'}
		<Alert.Root>
			<LockIcon aria-hidden="true" />
			<Alert.Title>The server is suspended</Alert.Title>
			<Alert.Description>SFTP cannot be used until the suspension is lifted.</Alert.Description>
		</Alert.Root>
	{:else if blocked === 'offline'}
		<Alert.Root>
			<ServerOffIcon aria-hidden="true" />
			<Alert.Title>The node is offline</Alert.Title>
			<Alert.Description>
				Nothing can connect until it is back. You can still change your password.
			</Alert.Description>
		</Alert.Root>
	{/if}

	{#if suspended}
		<!-- Nothing to show. -->
	{:else if access.loadFailure}
		<div
			class="flex flex-col items-center gap-3 rounded-lg border border-border bg-surface p-8 text-center"
			role="alert"
		>
			<h2 class="text-sm font-medium">Could not load the SFTP details</h2>
			<p class="text-[13px] text-text-secondary">{access.loadFailure.message}</p>
			<Button variant="secondary" onclick={() => access.load()}>Retry</Button>
		</div>
	{:else if !access.details}
		<div class="grid items-start gap-4 xl:grid-cols-2" aria-busy="true">
			<span class="sr-only" role="status">Loading the SFTP details</span>
			{#each [0, 1] as card (card)}
				<div class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4">
					<Skeleton class="h-4 w-32" />
					{#each [0, 1, 2, 3] as row (row)}<Skeleton class="h-9" />{/each}
				</div>
			{/each}
		</div>
	{:else}
		<div class="grid grid-cols-1 items-start gap-4 xl:grid-cols-2">
			<section
				aria-labelledby="{uid}-connection"
				class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4"
			>
				<div class="flex flex-col gap-1">
					<h2 id="{uid}-connection" class="text-sm font-semibold">Connection</h2>
					<p class="text-[13px] text-text-secondary">Connect with any SFTP program.</p>
				</div>
				{#if access.details.port === null}
					<p class="text-[13px] text-warning">This server's node offers no SFTP at the moment.</p>
				{/if}
				<dl class="flex flex-col gap-2.5">
					{#each access.rows as row (row.label)}
						{#if row.value !== null}
							<div class="flex flex-col gap-1">
								<dt class="text-xs text-text-secondary">{row.label}</dt>
								<dd>
									<CopyField label={row.label} value={row.value} isAddress={row.label === 'Host'} />
								</dd>
							</div>
						{/if}
					{/each}
				</dl>
			</section>

			<section
				aria-labelledby="{uid}-password"
				class="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4"
			>
				<div class="flex flex-col gap-1">
					<h2 id="{uid}-password" class="text-sm font-semibold">Password</h2>
					<p class="text-[13px] text-text-secondary">
						This password is yours alone, for this server only. Your account password does not work
						here.
					</p>
				</div>

				{#if access.password}
					<CopyField label="Password" value={access.password} />
					<p class="text-xs text-warning" role="status">Copy it now. It is not shown again.</p>
				{:else}
					<p class="rounded-sm text-[13px]" tabindex="-1" data-focus="status">
						{access.details.password_created_at
							? `A password is set since ${fullTime.format(Date.parse(access.details.password_created_at))}. It cannot be shown.`
							: 'You have no password for this server.'}
					</p>
				{/if}

				{#if !fromForm}{@render failure()}{/if}

				{#if access.confirming === 'replace'}
					{@render confirm('The old password stops working', 'Replace password', make)}
				{:else if access.confirming === 'delete'}
					{@render confirm('SFTP sign-in stops working', 'Delete password', () => {
						void access.remove();
					})}
				{:else}
					<div class="flex flex-wrap gap-2">
						<Button
							variant={isSet ? 'secondary' : 'default'}
							data-focus={isSet ? 'replace' : 'make'}
							loading={access.making}
							disabled={access.pending && !access.making}
							onclick={() => (isSet ? other('replace') : make())}
						>
							Generate password
						</Button>
						{#if isSet}
							<Button
								variant="ghost"
								data-focus="delete"
								disabled={access.pending}
								onclick={() => other('delete')}
							>
								Delete password
							</Button>
						{/if}
					</div>
				{/if}

				<form novalidate onsubmit={submit} class="flex flex-col gap-3 border-t border-border pt-3">
					<h3 class="text-[13px] font-semibold">Set your own password</h3>
					{#if fromForm}{@render failure()}{/if}
					<!-- So that a password manager files it under this name, not the account's. -->
					<input
						type="text"
						autocomplete="username"
						value={access.details.username}
						readonly
						hidden
					/>
					<Field.Field>
						<Field.Label for="{uid}-own">New SFTP password</Field.Label>
						<InputGroup.Root>
							<InputGroup.Input
								bind:ref={input}
								bind:value={own}
								id="{uid}-own"
								type={shown ? 'text' : 'password'}
								autocomplete="new-password"
								autocapitalize="none"
								autocorrect="off"
								spellcheck={false}
								class="font-mono"
								aria-invalid={fieldError ? 'true' : undefined}
								aria-describedby="{uid}-rules{fieldError ? ` ${uid}-error` : ''}"
							/>
							<InputGroup.Addon align="inline-end">
								<InputGroup.Button
									size="icon-sm"
									aria-label="Show password"
									aria-pressed={shown}
									onclick={() => (shown = !shown)}
								>
									{#if shown}
										<EyeOffIcon aria-hidden="true" />
									{:else}
										<EyeIcon aria-hidden="true" />
									{/if}
								</InputGroup.Button>
							</InputGroup.Addon>
						</InputGroup.Root>
						<Field.Description id="{uid}-rules">
							{MIN_PASSWORD} to {MAX_PASSWORD} characters: unaccented letters, digits, spaces and common
							symbols. Spaces count, also at the start and end. Not your account password.
						</Field.Description>
						{#if fieldError}
							<Field.Error id="{uid}-error">{fieldError}</Field.Error>
						{/if}
					</Field.Field>
					{#if access.confirming === 'set'}
						{@render confirm('The old password stops working', 'Replace password', () => {
							void set();
						})}
					{:else}
						<div>
							<Button
								type="submit"
								variant="secondary"
								data-focus="set"
								loading={access.pending && fromForm}
								disabled={access.pending && !fromForm}
							>
								Set password
							</Button>
						</div>
					{/if}
				</form>
			</section>
		</div>
	{/if}
</div>

<AlertDialog.Root
	open={leaving !== undefined}
	onOpenChange={(value) => {
		if (!value) leaving = undefined;
	}}
>
	<AlertDialog.Content>
		<AlertDialog.Header>
			<AlertDialog.Title>Leave before the password arrives?</AlertDialog.Title>
			<AlertDialog.Description>
				It is shown only once. If you leave now you will not see it, and the old one may already
				have stopped working.
			</AlertDialog.Description>
		</AlertDialog.Header>
		<AlertDialog.Footer>
			<AlertDialog.Cancel>Stay</AlertDialog.Cancel>
			<Button variant="destructive" onclick={leave}>Leave</Button>
		</AlertDialog.Footer>
	</AlertDialog.Content>
</AlertDialog.Root>
