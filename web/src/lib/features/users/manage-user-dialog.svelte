<!--
	What an admin can do to one person: change their role, make a password reset link, remove
	their two-factor, end their sessions, delete them. What the panel would refuse is said
	instead of asked. Each action is confirmed inside the dialog.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Link, Result, UserEntry, UsersApi } from '#lib/api/accounts.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { plural } from '#lib/features/templates/api.js';
	import LinkOnce from './link-once.svelte';
	import SendChoice from './send-choice.svelte';

	type Action = 'email' | 'role' | 'reset' | 'two-factor' | 'sessions' | 'delete';

	interface Props {
		open: boolean;
		/** It stays while the dialog closes, so that its text does not blank. */
		entry: UserEntry | undefined;
		/** The person is the admin who is looking. */
		self: boolean;
		/** The person is the only admin there is. */
		lastAdmin: boolean;
		api: Pick<
			UsersApi,
			'setEmail' | 'setAdmin' | 'remove' | 'resetLink' | 'removeTwoFactor' | 'endSessions'
		>;
		onChanged: (entry: UserEntry) => void;
		onRemoved: (entry: UserEntry) => void;
		accountHref?: string;
		/** The panel can send email, so it can send a reset link. */
		email?: boolean;
		/** Where focus goes after a delete, since the row that opened the dialog is gone. */
		focusAfter?: () => HTMLElement | null | undefined;
	}

	let {
		open = $bindable(false),
		entry,
		self,
		lastAdmin,
		api,
		onChanged,
		onRemoved,
		accountHref,
		email = false,
		focusAfter
	}: Props = $props();

	const uid = $props.id();
	const ONLY_ADMIN = 'This is the only admin. Make someone else an admin first.';

	let step = $state<'menu' | 'link' | Action>('menu');
	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let link = $state.raw<Link>();
	let byEmail = $state(true);
	let address = $state('');

	let heading = $state<HTMLElement | null>(null);
	let removed = false;

	// Opening starts afresh; closing forgets the link.
	$effect(() => {
		const opened = open;
		untrack(() => {
			if (opened) removed = false;
			step = 'menu';
			pending = false;
			message = '';
			link = undefined;
			byEmail = true;
			address = '';
		});
	});

	const name = $derived(visibleText(entry?.user.username ?? ''));
	const isAdmin = $derived(entry?.user.is_admin ?? false);
	const owns = $derived(entry?.server_count ?? 0);

	const stuck = $derived(isAdmin && lastAdmin ? ONLY_ADMIN : '');
	const undeletable = $derived(
		stuck ||
			(owns > 0
				? `Owns ${plural(owns, 'server')}. A server has to be deleted before its owner can be.`
				: '')
	);

	const confirm = $derived<Record<Action, { title: string; text: string; action: string }>>({
		email: {
			title: `Change the address of ${name}?`,
			text: 'It changes at once and counts as not confirmed. Reset links that are out stop working, and if the old address was confirmed, it is told by letter.',
			action: 'Change address'
		},
		role: isAdmin
			? {
					title: `Make ${name} a user?`,
					text: 'They keep the servers they own or are a member of, and lose every admin page.',
					action: 'Make user'
				}
			: {
					title: `Make ${name} an admin?`,
					text: 'An admin sees and changes everything on this panel: every server, node, template and user.',
					action: 'Make admin'
				},
		reset: {
			title: `Make a reset link for ${name}?`,
			text: 'Whoever opens the link chooses a new password for this account. Using it ends their sessions and deletes their API keys and SFTP passwords. It works once, for one day, and an earlier link stops working. Two-factor stays on.',
			action: 'Make link'
		},
		'two-factor': {
			title: `Remove two-factor from ${name}?`,
			text: 'For a lost phone. Their password alone signs them in, their recovery codes stop working and all their sessions end. If the rules require two-factor, they set it up again at the next sign-in.',
			action: 'Remove two-factor'
		},
		sessions: {
			title: `Sign ${name} out everywhere?`,
			text: 'Every browser they are signed in on has to sign in again, and their API keys and SFTP passwords are deleted. Their password stays.',
			action: 'Sign out everywhere'
		},
		delete: {
			title: `Delete ${name}?`,
			text: 'Their sessions, API keys, memberships and SFTP passwords end. What they did stays in the audit log under their name. This cannot be undone.',
			action: 'Delete user'
		}
	});

	async function go(to: 'menu' | Action) {
		step = to;
		message = '';
		address = '';
		await tick();
		heading?.focus();
	}

	function explain(failure: Extract<Result<unknown>, { ok: false }>): string {
		if (failure.code === 'last_admin') return ONLY_ADMIN;
		if (failure.code === 'user_in_use') {
			return `${name} owns servers. A server has to be deleted before its owner can be.`;
		}
		return failure.message;
	}

	async function run() {
		if (pending || !entry || step === 'menu' || step === 'link') return;
		const action = step;
		const id = entry.user.id;
		// Read now: the list changes the entry before the result is announced.
		const wasAdmin = isAdmin;
		pending = true;
		message = '';
		const result: Result<unknown> =
			action === 'email'
				? await api.setEmail(id, address.trim())
				: action === 'role'
					? await api.setAdmin(id, !wasAdmin)
					: action === 'reset'
						? await api.resetLink(id, email && byEmail)
						: action === 'two-factor'
							? await api.removeTwoFactor(id)
							: action === 'sessions'
								? await api.endSessions(id)
								: await api.remove(id);
		pending = false;
		if (!open) return;
		if (!result.ok) {
			message = result.fields.email ?? explain(result);
			attempt += 1;
			return;
		}

		if (action === 'delete') {
			removed = true;
			open = false;
			toast(`${name} deleted`);
			onRemoved(entry);
			return;
		}
		if (action === 'reset') {
			link = result.data as Link;
			step = 'link';
			await tick();
			heading?.focus();
			return;
		}
		if (action === 'email') {
			onChanged(result.data as UserEntry);
			toast(`Address of ${name} changed`);
		} else if (action === 'role') {
			onChanged(result.data as UserEntry);
			toast(wasAdmin ? `${name} is now a user` : `${name} is now an admin`);
		} else if (action === 'two-factor') {
			onChanged({ ...entry, two_factor: false, last_active_at: null });
			toast(`Two-factor removed from ${name}`);
		} else {
			onChanged({ ...entry, last_active_at: null });
			toast(`${name} signed out everywhere. Their API keys and SFTP passwords were deleted.`);
		}
		await go('menu');
	}

	function closed(event: Event) {
		const target = removed ? focusAfter?.() : undefined;
		if (!target) return;
		event.preventDefault();
		target.focus();
	}

	const row = 'flex flex-wrap items-center justify-between gap-3 px-4 py-3';
	const rowText = 'flex min-w-0 flex-1 basis-48 flex-col gap-0.5';
	const sub = 'text-[13px] text-text-secondary';
	const title = 'wrap-anywhere outline-none';
</script>

<Dialog.Root bind:open>
	<!-- A stray click must not throw away a link that cannot be shown again. -->
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] overflow-y-auto sm:max-w-[520px]"
		interactOutsideBehavior={step === 'menu' ? 'close' : 'ignore'}
		onCloseAutoFocus={closed}
	>
		{#if step === 'link' && link}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class={title}>
					Copy the reset link for {name}
				</Dialog.Title>
				<Dialog.Description>This is the only time the link is shown.</Dialog.Description>
			</Dialog.Header>
			<LinkOnce {link} />
			<Dialog.Footer>
				<Button variant="outline" onclick={() => go('menu')}>Back</Button>
				<Button onclick={() => (open = false)}>Done</Button>
			</Dialog.Footer>
		{:else if step === 'menu' && entry}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class={title}>Manage {name}</Dialog.Title>
				<Dialog.Description>
					<span class="wrap-anywhere">{visibleText(entry.user.email)}</span>.
					{isAdmin ? 'Admin' : 'User'}{self ? ', and this is you' : ''}.
				</Dialog.Description>
			</Dialog.Header>

			<div class="flex flex-col divide-y divide-border rounded-md border border-border">
				<div class={row}>
					<div class={rowText}>
						<span class="font-medium">Email address</span>
						<span class={sub}>
							{entry.email_confirmed
								? 'Confirmed.'
								: 'Not confirmed, so they cannot reset a forgotten password by email.'}
						</span>
					</div>
					<Button variant="secondary" onclick={() => go('email')}>Change address</Button>
				</div>
				<div class={row}>
					<div class={rowText}>
						<span class="font-medium">Role</span>
						<span id="{uid}-role" class={sub}>
							{stuck ||
								(isAdmin
									? 'An admin. They see and change everything on this panel.'
									: 'A user. They see only their own servers.')}
						</span>
					</div>
					<Button
						variant="secondary"
						disabled={Boolean(stuck)}
						aria-describedby="{uid}-role"
						onclick={() => go('role')}
					>
						{isAdmin ? 'Make user' : 'Make admin'}
					</Button>
				</div>
				{#if self}
					<p class="{row} {sub}">
						<span>
							Your own password, two-factor and sessions are on
							{#if accountHref}
								<a href={accountHref} class="text-text underline underline-offset-4">
									your account page
								</a>.
							{:else}
								your account page.
							{/if}
						</span>
					</p>
				{:else}
					<div class={row}>
						<div class={rowText}>
							<span class="font-medium">Password</span>
							<span class={sub}>
								A link that lets them choose a new one. You send it. Using it deletes their API keys
								and SFTP passwords.
							</span>
						</div>
						<Button variant="secondary" onclick={() => go('reset')}>Reset link</Button>
					</div>
					<div class={row}>
						<div class={rowText}>
							<span class="font-medium">Two-factor</span>
							<span id="{uid}-two-factor" class={sub}>
								{entry.two_factor
									? 'On. Remove it when they have lost their phone and their codes.'
									: 'Off. There is nothing to remove.'}
							</span>
						</div>
						<Button
							variant="secondary"
							disabled={!entry.two_factor}
							aria-describedby="{uid}-two-factor"
							onclick={() => go('two-factor')}
						>
							Remove
						</Button>
					</div>
					<div class={row}>
						<div class={rowText}>
							<span class="font-medium">Sessions</span>
							<span class={sub}>
								Sign them out of every browser and delete their API keys and SFTP passwords.
							</span>
						</div>
						<Button variant="secondary" onclick={() => go('sessions')}>Sign out</Button>
					</div>
				{/if}
				<div class={row}>
					<div class={rowText}>
						<span class="font-medium">Delete</span>
						<span id="{uid}-delete" class={sub}>
							{undeletable || 'Removes the account and everything that signs in as it.'}
						</span>
					</div>
					<Button
						variant="destructive"
						disabled={Boolean(undeletable)}
						aria-describedby="{uid}-delete"
						onclick={() => go('delete')}
					>
						Delete
					</Button>
				</div>
			</div>

			<Dialog.Footer showCloseButton />
		{:else if step !== 'menu' && step !== 'link'}
			<Dialog.Header>
				<Dialog.Title bind:ref={heading} tabindex={-1} class={title}>
					{confirm[step].title}
				</Dialog.Title>
				<Dialog.Description>{confirm[step].text}</Dialog.Description>
			</Dialog.Header>
			{#if message}
				{#key attempt}
					<Alert.Root variant="destructive">
						<Alert.Description class="text-text">{message}</Alert.Description>
					</Alert.Root>
				{/key}
			{/if}
			{#if step === 'email'}
				<Field.Field>
					<Field.Label for="{uid}-address">New address</Field.Label>
					<Input
						bind:value={address}
						id="{uid}-address"
						name="email"
						type="email"
						autocomplete="off"
						autocapitalize="none"
						spellcheck={false}
						maxlength={254}
						aria-required="true"
						onkeydown={(event: KeyboardEvent) => event.key === 'Enter' && run()}
					/>
				</Field.Field>
			{/if}
			<Dialog.Footer>
				<Button variant="outline" disabled={pending} onclick={() => go('menu')}>Back</Button>
				<Button
					disabled={step === 'email' && !address.trim()}
					variant={step === 'email' || step === 'reset' || (step === 'role' && isAdmin === false)
						? 'default'
						: 'destructive'}
					loading={pending}
					onclick={run}
				>
					{confirm[step].action}
				</Button>
			</Dialog.Footer>
		{/if}
	</Dialog.Content>
</Dialog.Root>
