<!--
	Sharing a server with someone by email address, and the invites that are still open. Shown
	only where the panel can send email.
-->
<script lang="ts">
	import MailPlusIcon from '@lucide/svelte/icons/mail-plus';
	import { onMount } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { MemberInvitesApi, ServerInvite } from '#lib/api/accounts.js';
	import type { Failure, Permission } from '#lib/api/panel.js';
	import ConfirmDialog from '#lib/components/app/confirm-dialog.svelte';
	import FormDialog from '#lib/components/app/form-dialog.svelte';
	import LoadState from '#lib/components/app/load-state.svelte';
	import TextField from '#lib/components/app/text-field.svelte';
	import UntrustedText, { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import PermissionPicker from '#lib/features/permissions/permission-picker.svelte';
	import { FOR_MEMBERS, permissionSummary } from '#lib/features/permissions/permissions.js';
	import { longDate } from '#lib/time.js';

	interface Props {
		api: MemberInvitesApi;
		/** Why the person who is inviting cannot give a permission. */
		locked: (permission: Permission) => string | undefined;
		/** An address with an account is added at once, so the members may have changed. */
		onInvited: () => void;
	}

	let { api, locked, onInvited }: Props = $props();

	const uid = $props.id();

	let invites = $state.raw<ServerInvite[]>();
	let failure = $state.raw<Failure>();

	let inviting = $state(false);
	let email = $state('');
	let permissions = $state<Permission[]>([]);
	let errors = $state<Record<string, string>>({});
	let withdrawing = $state.raw<ServerInvite>();
	let confirming = $state(false);
	let heading = $state<HTMLElement | null>(null);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		failure = undefined;
		const result = await api.list(own.signal);
		if (own.signal.aborted) return;
		if (result.ok) invites = result.data;
		else failure = result;
	}

	onMount(() => {
		void load();
		return () => request?.abort();
	});

	function open() {
		email = '';
		permissions = [];
		inviting = true;
	}

	async function send() {
		const wrong: Record<string, string> = {};
		if (!email.includes('@')) wrong.email = 'Enter their email address.';
		if (permissions.length === 0) wrong.permissions = 'Tick at least one permission.';
		if (Object.keys(wrong).length > 0) {
			errors = wrong;
			return undefined;
		}
		const result = await api.create(email.trim(), permissions);
		if (result.ok) {
			// The panel does not say whether the address has an account.
			toast('Sent. They get an email.');
			void load();
			onInvited();
		}
		return result;
	}
</script>

<section
	aria-labelledby="{uid}-title"
	class="overflow-hidden rounded-lg border border-border bg-surface"
>
	<div class="flex flex-wrap items-center justify-between gap-3 px-4 py-4 sm:px-5">
		<div class="flex min-w-0 flex-col gap-0.5">
			<h3
				bind:this={heading}
				id="{uid}-title"
				tabindex="-1"
				class="text-[15px] leading-[22px] font-semibold outline-none"
			>
				Invites by email
			</h3>
			<p class="text-[13px] text-text-secondary">
				Someone without an account joins when they accept.
			</p>
		</div>
		<Button variant="secondary" disabled={!invites} onclick={open}>
			<MailPlusIcon aria-hidden="true" />Invite by email
		</Button>
	</div>
	<div class={!invites ? 'border-t border-border p-4' : undefined}>
		<LoadState what="invites" {failure} loading={!invites} onRetry={load}>
			{#if invites?.length === 0}
				<p class="border-t border-border px-4 py-4 text-[13px] text-text-secondary sm:px-5">
					No open invites.
				</p>
			{:else}
				<ul>
					{#each invites ?? [] as invite (invite.id)}
						<li
							class="flex flex-wrap items-center justify-between gap-3 border-t border-border px-4 py-4 sm:px-5"
						>
							<div class="flex min-w-0 flex-1 basis-56 flex-col gap-0.5">
								<span class="font-medium wrap-anywhere"><UntrustedText text={invite.email} /></span>
								<span class="text-[13px] text-text-secondary">
									{permissionSummary(invite.permissions)}. Open until {longDate(
										Date.parse(invite.expires_at),
										Date.now()
									)}.
								</span>
							</div>
							<Button
								variant="destructive"
								onclick={() => {
									withdrawing = invite;
									confirming = true;
								}}
							>
								Withdraw<span class="sr-only"> the invite for {visibleText(invite.email)}</span>
							</Button>
						</li>
					{/each}
				</ul>
			{/if}
		</LoadState>
	</div>
</section>

<FormDialog
	bind:open={inviting}
	bind:errors
	title="Invite by email"
	description="They get this server only, with what you tick."
	action="Send invite"
	submit={send}
	class="sm:max-w-[560px]"
>
	<TextField label="Email" bind:value={email} error={errors.email} maxlength={254} />
	<fieldset class="flex flex-col gap-2">
		<legend class="mb-2 text-[13px] font-medium">Permissions</legend>
		<PermissionPicker bind:value={permissions} offered={FOR_MEMBERS} {locked} />
		{#if errors.permissions && permissions.length === 0}
			<p class="text-[13px] text-danger" role="alert">{errors.permissions}</p>
		{/if}
	</fieldset>
</FormDialog>

<ConfirmDialog
	bind:open={confirming}
	title="Withdraw the invite?"
	description="The link sent to {visibleText(withdrawing?.email ?? '')} stops working."
	action="Withdraw invite"
	run={async () => {
		const result = await api.withdraw(withdrawing?.id ?? '');
		return result.ok || result.code !== 'not_found' ? result : { ok: true, data: undefined };
	}}
	onDone={() => {
		invites = invites?.filter((other) => other.id !== withdrawing?.id);
		toast('Invite withdrawn');
	}}
	focusAfter={() => heading}
/>
