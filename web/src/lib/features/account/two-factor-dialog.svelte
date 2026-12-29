<!--
	Two-factor for the signed-in person. While it is off the dialog sets it up. While it is on
	it makes new recovery codes or turns it off, and says why it cannot be turned off where the
	panel's rules require it.
-->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import type { Account, AccountApi } from '#lib/api/accounts.js';
	import PasswordField from '#lib/components/app/password-field.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import RecoveryCodes from '#lib/features/two-factor/recovery-codes.svelte';
	import TwoFactorSetup, { type SetupStep } from '#lib/features/two-factor/two-factor-setup.svelte';

	interface Props {
		open: boolean;
		account: Account | undefined;
		api: Pick<
			AccountApi,
			'setupTwoFactor' | 'enableTwoFactor' | 'newRecoveryCodes' | 'disableTwoFactor'
		>;
		/** Called whenever the account is no longer as it was shown. */
		onChanged: () => void;
	}

	let { open = $bindable(false), account, api, onChanged }: Props = $props();

	const uid = $props.id();
	const REQUIRED =
		'This panel requires two-factor for your account, so it cannot be turned off.';

	/** What it was when the dialog opened: setting it up must not turn the dialog into the menu. */
	let wasOn = $state(false);
	let mode = $state<'menu' | 'new-codes' | 'off'>('menu');
	let setupStep = $state<SetupStep>('password');

	let password = $state('');
	let fieldError = $state('');
	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);
	let codes = $state.raw<string[]>();

	let passwordInput = $state<HTMLInputElement | null>(null);

	// Opening starts afresh; closing forgets the password and the codes.
	$effect(() => {
		const opened = open;
		untrack(() => {
			if (opened) wasOn = account?.two_factor ?? false;
			mode = 'menu';
			setupStep = 'password';
			password = '';
			fieldError = '';
			pending = false;
			message = '';
			codes = undefined;
		});
	});

	// Codes that are on the screen are shown once, so nothing but saving them closes the dialog.
	const showingCodes = $derived(wasOn ? codes !== undefined : setupStep === 'codes');
	const inMenu = $derived(wasOn && mode === 'menu');

	async function go(to: 'menu' | 'new-codes' | 'off') {
		mode = to;
		password = '';
		fieldError = '';
		message = '';
		await tick();
		passwordInput?.focus();
	}

	async function fail(text: string, field: string) {
		pending = false;
		message = text;
		fieldError = field;
		attempt += 1;
		await tick();
		passwordInput?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		if (!password) {
			await fail('', 'Enter your password.');
			return;
		}

		pending = true;
		const typed = password;
		password = '';
		if (mode === 'new-codes') {
			const result = await api.newRecoveryCodes(typed);
			if (!open) return;
			if (result.ok) {
				pending = false;
				codes = result.data.codes;
				onChanged();
			} else if (result.fields.password) await fail('', 'That password is not right.');
			else await fail(result.message, '');
			return;
		}

		const result = await api.disableTwoFactor(typed);
		if (!open) return;
		if (result.ok) {
			open = false;
			toast('Two-factor turned off');
			onChanged();
		} else if (result.fields.password) await fail('', 'That password is not right.');
		else await fail(result.code === 'conflict' ? REQUIRED : result.message, '');
	}

	const row = 'flex flex-wrap items-center justify-between gap-3 px-4 py-3';
</script>

<Dialog.Root bind:open>
	<Dialog.Content
		class="max-h-[calc(100svh-2rem)] overflow-y-auto"
		interactOutsideBehavior={inMenu ? 'close' : 'ignore'}
		escapeKeydownBehavior={showingCodes ? 'ignore' : 'close'}
		showCloseButton={!showingCodes}
	>
		{#if !wasOn}
			<TwoFactorSetup
				{api}
				bind:step={setupStep}
				onCancel={() => (open = false)}
				onEnabled={onChanged}
				onDone={() => (open = false)}
			>
				{#snippet header(title, description)}
					<Dialog.Header>
						<Dialog.Title>{title}</Dialog.Title>
						<Dialog.Description>{description}</Dialog.Description>
					</Dialog.Header>
				{/snippet}
			</TwoFactorSetup>
		{:else if codes}
			<Dialog.Header>
				<Dialog.Title>Save your new recovery codes</Dialog.Title>
				<Dialog.Description>The codes you had before no longer work.</Dialog.Description>
			</Dialog.Header>
			<RecoveryCodes {codes} onSaved={() => (open = false)} />
		{:else if mode === 'menu'}
			<Dialog.Header>
				<Dialog.Title>Two-factor authentication</Dialog.Title>
				<Dialog.Description>
					On. You sign in with your password and a code from your authenticator app.
				</Dialog.Description>
			</Dialog.Header>

			<div class="flex flex-col divide-y divide-border rounded-md border border-border">
				<div class={row}>
					<div class="flex min-w-0 flex-1 basis-40 flex-col gap-0.5">
						<span class="font-medium">Recovery codes</span>
						<span class="text-[13px] text-text-secondary">
							{account?.recovery_codes_left ?? 0} left. Making new ones voids these.
						</span>
					</div>
					<Button variant="secondary" onclick={() => go('new-codes')}>New codes</Button>
				</div>
				<div class={row}>
					<div class="flex min-w-0 flex-1 basis-40 flex-col gap-0.5">
						<span class="font-medium">Turn off</span>
						<span id="{uid}-off" class="text-[13px] text-text-secondary">
							{account?.two_factor_required
								? REQUIRED
								: 'Your password alone signs you in.'}
						</span>
					</div>
					<Button
						variant="destructive"
						disabled={account?.two_factor_required}
						aria-describedby="{uid}-off"
						onclick={() => go('off')}
					>
						Turn off
					</Button>
				</div>
			</div>

			<Dialog.Footer showCloseButton />
		{:else}
			<Dialog.Header>
				<Dialog.Title>
					{mode === 'off' ? 'Turn off two-factor' : 'Make new recovery codes'}
				</Dialog.Title>
				<Dialog.Description>
					{mode === 'off'
						? 'Your password alone will sign you in, and your recovery codes stop working.'
						: 'The codes you have now stop working.'}
					Enter your password to go on.
				</Dialog.Description>
			</Dialog.Header>

			<form novalidate onsubmit={submit} class="flex flex-col gap-4">
				{#if message}
					{#key attempt}
						<Alert.Root variant="destructive">
							<Alert.Description class="text-text">{message}</Alert.Description>
						</Alert.Root>
					{/key}
				{/if}

				<PasswordField
					id="{uid}-password"
					label="Password"
					bind:value={password}
					bind:error={fieldError}
					bind:ref={passwordInput}
				/>

				<Dialog.Footer>
					<Button variant="outline" onclick={() => go('menu')}>Back</Button>
					<Button
						type="submit"
						variant={mode === 'off' ? 'destructive' : 'default'}
						loading={pending}
					>
						{mode === 'off' ? 'Turn off two-factor' : 'Make new codes'}
					</Button>
				</Dialog.Footer>
			</form>
		{/if}
	</Dialog.Content>
</Dialog.Root>
