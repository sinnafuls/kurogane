<!--
	Invites someone, or with `invite` manages an invite that is out: a new link for it, or
	withdrawing it. A link is shown once and is kept only while the dialog is open.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Invite, Link, UsersApi } from '#lib/api/accounts.js';
	import Segments from '#lib/components/app/segments.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { fullTime } from '#lib/features/files/format.js';
	import LinkOnce from './link-once.svelte';
	import SendChoice from './send-choice.svelte';

	interface Props {
		open: boolean;
		/** An invite that is out. It stays while the dialog closes, so that its text does not blank. */
		invite?: Invite;
		api: Pick<UsersApi, 'invite' | 'withdrawInvite'>;
		/** The panel can send email, so it can send the link. */
		email?: boolean;
		/** How many days a new link works, from the sign-in rules. */
		days?: number;
		/** Called when the list of invites is no longer current. */
		onChanged: () => void;
		/** Where focus goes after a withdrawal, since the row that opened the dialog is gone. */
		focusAfter?: () => HTMLElement | null | undefined;
	}

	let {
		open = $bindable(false),
		invite,
		api,
		email: canSend = false,
		days,
		onChanged,
		focusAfter
	}: Props = $props();

	const uid = $props.id();
	const roles = [
		{ value: 'user', label: 'User' },
		{ value: 'admin', label: 'Admin' }
	] as const;

	let email = $state('');
	let role = $state<'user' | 'admin'>('user');
	let step = $state<'form' | 'menu' | 'renew' | 'withdraw' | 'link'>('form');
	let pending = $state(false);
	let message = $state('');
	let fieldError = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let link = $state.raw<Link>();
	let byEmail = $state(true);
	let sentTo = $state('');

	let emailInput = $state<HTMLInputElement | null>(null);
	let heading = $state<HTMLElement | null>(null);
	let withdrawn = false;

	// Opening starts afresh; closing forgets the link.
	$effect(() => {
		const opened = open;
		untrack(() => {
			if (opened) {
				step = invite ? 'menu' : 'form';
				withdrawn = false;
			}
			email = '';
			role = 'user';
			pending = false;
			message = '';
			fieldError = '';
			link = undefined;
			byEmail = true;
		});
	});

	const address = $derived(visibleText(invite?.email ?? ''));

	async function go(to: 'menu' | 'renew' | 'withdraw') {
		step = to;
		message = '';
		await tick();
		heading?.focus();
	}

	async function fail(text: string, field = '') {
		pending = false;
		message = text;
		fieldError = field;
		attempt += 1;
		await tick();
		if (field) emailInput?.focus();
	}

	async function send(to: string, isAdmin: boolean) {
		pending = true;
		const result = await api.invite(to, isAdmin, canSend && byEmail);
		if (!open) return;
		if (result.ok) {
			pending = false;
			message = '';
			sentTo = result.data.invite.email;
			link = result.data.link;
			step = 'link';
			onChanged();
			await tick();
			heading?.focus();
			return;
		}
		if (result.code === 'conflict') {
			await fail('', 'Someone with this address already has an account.');
		} else if (result.fields.email) await fail('', result.fields.email);
		else await fail(result.message);
		// The field exists only in the form: elsewhere the reason goes above the buttons.
		if (step !== 'form' && fieldError) {
			message = fieldError;
			fieldError = '';
		}
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		const to = email.trim();
		if (!to.includes('@')) {
			await fail('', 'Enter their email address.');
			return;
		}
		await send(to, role === 'admin');
	}

	async function withdraw() {
		if (pending || !invite) return;
		pending = true;
		const result = await api.withdrawInvite(invite.id);
		if (!open) return;
		// One that is gone already is as good as withdrawn.
		if (result.ok || result.code === 'not_found') {
			withdrawn = true;
			open = false;
			toast('Invite withdrawn');
			onChanged();
		} else await fail(result.message);
	}

	function closed(event: Event) {
		const target = withdrawn ? focusAfter?.() : undefined;
		if (!target) return;
		event.preventDefault();
		target.focus();
	}

	const row = 'flex flex-wrap items-center justify-between gap-3 px-4 py-3';
	const rowText = 'flex min-w-0 flex-1 basis-48 flex-col gap-0.5';
	const sub = 'text-[13px] text-text-secondary';
	const title = 'wrap-anywhere outline-none';
</script>

{#snippet failure()}
	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}
{/snippet}

<Dialog.Root bind:open>
	<!-- A stray click must not throw away a link that cannot be shown again. -->
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] overflow-y-auto"
		interactOutsideBehavior={step === 'link' ? 'ignore' : 'close'}
		onCloseAutoFocus={closed}
	>
		{#if step === 'link' && link}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class={title}>
					{link.url === null ? 'Invite sent' : 'Copy the invite link'}
				</Dialog.Title>
				<Dialog.Description>
					For <span class="wrap-anywhere text-text"><UntrustedText text={sentTo} /></span>.
					{link.url === null ? '' : 'This is the only time the link is shown.'}
				</Dialog.Description>
			</Dialog.Header>
			<LinkOnce {link} />
			<Dialog.Footer>
				<Button onclick={() => (open = false)}>Done</Button>
			</Dialog.Footer>
		{:else if step === 'form'}
			<Dialog.Header>
				<Dialog.Title>Invite user</Dialog.Title>
				<Dialog.Description>
					{canSend && byEmail ? 'They get a link by email' : 'You get a link to send them'}. They
					choose their own username and password{days
						? `, within ${days === 1 ? '1 day' : `${days} days`}`
						: ''}.
				</Dialog.Description>
			</Dialog.Header>

			<form novalidate onsubmit={submit} class="flex flex-col gap-4">
				{@render failure()}

				<Field.Field>
					<Field.Label for="{uid}-email">Email</Field.Label>
					<Input
						bind:ref={emailInput}
						bind:value={email}
						oninput={() => (fieldError = '')}
						id="{uid}-email"
						name="email"
						type="email"
						maxlength={254}
						autocomplete="off"
						autocapitalize="none"
						spellcheck={false}
						placeholder="name@example.com"
						aria-required="true"
						aria-invalid={fieldError ? 'true' : undefined}
						aria-describedby="{uid}-email-hint{fieldError ? ` ${uid}-email-error` : ''}"
					/>
					<Field.Description id="{uid}-email-hint">
						It becomes the address of their account. An earlier invite for it stops working.
					</Field.Description>
					{#if fieldError}
						<Field.Error id="{uid}-email-error">{fieldError}</Field.Error>
					{/if}
				</Field.Field>

				<div class="flex flex-col gap-2">
					<span id="{uid}-role" class="text-[13px] font-medium">Role</span>
					<div class="flex"><Segments label="Role" options={roles} bind:value={role} /></div>
					<p class="text-xs leading-4 {role === 'admin' ? 'text-warning' : 'text-text-secondary'}">
						{role === 'admin'
							? 'An admin sees and changes everything on this panel: every server, node, template and user.'
							: 'A user sees only the servers they own or are a member of.'}
					</p>
				</div>

				{#if canSend}
					<SendChoice bind:checked={byEmail} />
				{/if}

				<Dialog.Footer>
					<Button variant="outline" onclick={() => (open = false)}>Cancel</Button>
					<Button type="submit" loading={pending}>
						{canSend && byEmail ? 'Send invite' : 'Create invite link'}
					</Button>
				</Dialog.Footer>
			</form>
		{:else if step === 'menu' && invite}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class={title}>
					Invite for {address}
				</Dialog.Title>
				<Dialog.Description>
					Invited as {invite.is_admin ? 'an admin' : 'a user'} on
					{fullTime.format(Date.parse(invite.created_at))}. The link works until
					{fullTime.format(Date.parse(invite.expires_at))}.
				</Dialog.Description>
			</Dialog.Header>

			<div class="flex flex-col divide-y divide-border rounded-md border border-border">
				<div class={row}>
					<div class={rowText}>
						<span class="font-medium">New link</span>
						<span class={sub}>The link cannot be shown again. A new one replaces it.</span>
					</div>
					<Button variant="secondary" onclick={() => go('renew')}>New link</Button>
				</div>
				<div class={row}>
					<div class={rowText}>
						<span class="font-medium">Withdraw</span>
						<span class={sub}>The link stops working and the invite is removed.</span>
					</div>
					<Button variant="destructive" onclick={() => go('withdraw')}>Withdraw</Button>
				</div>
			</div>

			<Dialog.Footer showCloseButton />
		{:else if invite}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class={title}>
					{step === 'renew'
						? `Make a new link for ${address}?`
						: `Withdraw the invite for ${address}?`}
				</Dialog.Title>
				<Dialog.Description>
					{step === 'renew'
						? 'The link you sent before stops working at once.'
						: 'The link you sent stops working at once. You can invite the same address again later.'}
				</Dialog.Description>
			</Dialog.Header>
			{@render failure()}
			{#if step === 'renew' && canSend}
				<SendChoice bind:checked={byEmail} />
			{/if}
			<Dialog.Footer>
				<Button variant="outline" disabled={pending} onclick={() => go('menu')}>Back</Button>
				{#if step === 'renew'}
					<Button loading={pending} onclick={() => send(invite.email, invite.is_admin)}>
						Make new link
					</Button>
				{:else}
					<Button variant="destructive" loading={pending} onclick={withdraw}>
						Withdraw invite
					</Button>
				{/if}
			</Dialog.Footer>
		{/if}
	</Dialog.Content>
</Dialog.Root>
