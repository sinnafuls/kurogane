<!--
	Turning two-factor on, in three steps: the password, the secret to scan or type with the
	first code from it, and the recovery codes. The password is dropped as soon as the panel has
	taken it, and the secret and the codes leave with this component.
-->
<script lang="ts" module>
	import { branding } from '#lib/branding.svelte.js';
	export type SetupStep = 'password' | 'scan' | 'codes';
</script>

<script lang="ts">
	import { onMount, tick, type Snippet } from 'svelte';
	import type { TwoFactorSetup, TwoFactorSetupApi } from '#lib/api/accounts.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import CopyField from '#lib/features/sftp/copy-field.svelte';
	import QrCode from './qr-code.svelte';
	import RecoveryCodes from './recovery-codes.svelte';

	interface Props {
		api: TwoFactorSetupApi;
		/** Draws the title and the line under it, which a dialog and a page do differently. */
		header: Snippet<[title: string, description: string]>;
		/** Buttons in a row at the end, as in a dialog, or one under the other. */
		layout?: 'dialog' | 'page';
		/** What the last button says. */
		doneLabel?: string;
		/** Left out where there is no way back, as when two-factor is required. */
		onCancel?: () => void;
		/** Asked before the password is sent. False stops there: the page is leaving. */
		beforeBegin?: () => Promise<boolean>;
		/** Called once two-factor is on, before the recovery codes have been saved. */
		onEnabled?: () => void;
		/** Called when the person has saved the recovery codes. */
		onDone: () => void;
		step?: SetupStep;
	}

	let {
		api,
		header,
		layout = 'dialog',
		doneLabel = 'Done',
		onCancel,
		beforeBegin,
		onEnabled,
		onDone,
		step = $bindable('password')
	}: Props = $props();

	const uid = $props.id();

	let password = $state('');
	let code = $state('');
	let pending = $state(false);
	let message = $state('');
	let fieldError = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let setup = $state.raw<TwoFactorSetup>();
	let codes = $state.raw<string[]>();

	let passwordInput = $state<HTMLInputElement | null>(null);
	let codeInput = $state<HTMLInputElement | null>(null);

	// Four characters at a time are easier to type from one screen into another.
	const secret = $derived(setup?.secret.replace(/(.{4})(?=.)/g, '$1 ') ?? '');

	const footer = $derived(
		layout === 'dialog'
			? 'flex flex-col-reverse gap-2 pt-1 sm:flex-row sm:justify-end'
			: 'flex flex-col gap-2'
	);

	// A dialog focuses its first field itself. Doing it here as well would come first, and the
	// dialog would then give the focus back to this field, which is gone, when it closes.
	onMount(() => {
		if (layout === 'page') passwordInput?.focus();
	});

	async function fail(text: string, field: string, input: HTMLInputElement | null) {
		pending = false;
		message = text;
		fieldError = field;
		attempt += 1;
		await tick();
		input?.focus();
	}

	async function begin(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		if (!password) {
			await fail('', 'Enter your password.', passwordInput);
			return;
		}

		pending = true;
		if (beforeBegin && !(await beforeBegin())) {
			password = '';
			return;
		}
		const result = await api.setupTwoFactor(password);
		password = '';
		if (!result.ok) {
			if (result.fields.password) await fail('', 'That password is not right.', passwordInput);
			else if (result.code === 'conflict')
				await fail('Two-factor is already on.', '', passwordInput);
			else await fail(result.message, '', passwordInput);
			return;
		}

		pending = false;
		message = '';
		fieldError = '';
		setup = result.data;
		step = 'scan';
		await tick();
		codeInput?.focus();
	}

	async function enable(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;
		if (!code.trim()) {
			await fail('', 'Enter the code from your app.', codeInput);
			return;
		}

		pending = true;
		const result = await api.enableTwoFactor(code.trim());
		code = '';
		if (!result.ok) {
			if (result.fields.code) {
				await fail('', 'That code is not right. Wait for the next one and try again.', codeInput);
			} else if (result.code === 'conflict') {
				// A setup is void after ten minutes, or once another one has begun.
				setup = undefined;
				step = 'password';
				await tick();
				await fail('This setup is no longer valid. Enter your password to start again.', '', null);
				passwordInput?.focus();
			} else {
				await fail(result.message, '', codeInput);
			}
			return;
		}

		pending = false;
		message = '';
		fieldError = '';
		setup = undefined;
		codes = result.data.codes;
		step = 'codes';
		onEnabled?.();
	}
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

{#if step === 'codes' && codes}
	{@render header(
		'Save your recovery codes',
		'Two-factor is on. These codes are the way in when you do not have your phone.'
	)}
	<RecoveryCodes {codes} {doneLabel} {layout} onSaved={onDone} />
{:else if step === 'scan' && setup}
	{@render header(
		`Add ${branding.name} to your app`,
		'Scan the code with an authenticator app, then enter the six digits it shows.'
	)}
	<form novalidate onsubmit={enable} class="flex flex-col gap-4">
		{@render failure()}

		<div class="flex justify-center rounded-md border border-border bg-well p-4">
			<QrCode rows={setup.qr} label="QR code that adds {branding.name} to an authenticator app" />
		</div>

		<div class="flex flex-col gap-1.5">
			<p id="{uid}-secret-label" class="text-xs font-medium text-text-secondary">
				Or type this key into the app
			</p>
			<CopyField label="Key" value={secret} />
		</div>

		<Field.Field>
			<Field.Label for="{uid}-code">Code from the app</Field.Label>
			<Input
				bind:ref={codeInput}
				bind:value={code}
				oninput={() => (fieldError = '')}
				id="{uid}-code"
				name="code"
				type="text"
				inputmode="numeric"
				autocomplete="one-time-code"
				autocorrect="off"
				spellcheck={false}
				maxlength={12}
				placeholder="000 000"
				class="font-mono"
				aria-required="true"
				aria-invalid={fieldError ? 'true' : undefined}
				aria-describedby={fieldError ? `${uid}-code-error` : undefined}
			/>
			{#if fieldError}
				<Field.Error id="{uid}-code-error">{fieldError}</Field.Error>
			{/if}
		</Field.Field>

		<div class={footer}>
			{#if onCancel}
				<Button variant="outline" onclick={onCancel}>Cancel</Button>
			{/if}
			<Button type="submit" loading={pending}>Turn on two-factor</Button>
		</div>
	</form>
{:else}
	{@render header(
		'Set up two-factor',
		'You sign in with your password and a code from an authenticator app on your phone. Enter your password to begin.'
	)}
	<form novalidate onsubmit={begin} class="flex flex-col gap-4">
		{@render failure()}

		<Field.Field>
			<Field.Label for="{uid}-password">Password</Field.Label>
			<Input
				bind:ref={passwordInput}
				bind:value={password}
				oninput={() => (fieldError = '')}
				id="{uid}-password"
				name="password"
				type="password"
				autocomplete="current-password"
				aria-required="true"
				aria-invalid={fieldError ? 'true' : undefined}
				aria-describedby={fieldError ? `${uid}-password-error` : undefined}
			/>
			{#if fieldError}
				<Field.Error id="{uid}-password-error">{fieldError}</Field.Error>
			{/if}
		</Field.Field>

		<div class={footer}>
			{#if onCancel}
				<Button variant="outline" onclick={onCancel}>Cancel</Button>
			{/if}
			<Button type="submit" loading={pending}>Continue</Button>
		</div>
	</form>
{/if}
