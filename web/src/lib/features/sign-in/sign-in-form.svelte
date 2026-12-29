<!--
	Signing in: the name and password, then a code where the account has two-factor on. The
	panel keeps nothing between the two steps, so the password stays in this component's memory
	until the code is accepted or the person goes back.
-->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { signIn as askPanel, type SignIn, type SignInField } from '#lib/auth/session.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import AuthHeading from './auth-heading.svelte';

	interface Props {
		/** Called once the panel has accepted the sign-in. */
		onSignedIn: (setupRequired: boolean) => void | Promise<void>;
		signIn?: SignIn;
		/** Whether the step that asks for a code exists. */
		codeStep?: boolean;
	}

	let { onSignedIn, signIn = askPanel, codeStep = true }: Props = $props();

	const uid = $props.id();

	let step = $state<'password' | 'code'>('password');
	let recovery = $state(false);
	let login = $state('');
	let password = $state('');
	let code = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<SignInField, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let loginInput = $state<HTMLInputElement | null>(null);
	let passwordInput = $state<HTMLInputElement | null>(null);
	let codeInput = $state<HTMLInputElement | null>(null);

	onMount(() => loginInput?.focus());

	async function askForCode() {
		step = 'code';
		recovery = false;
		code = '';
		message = '';
		fields = {};
		await tick();
		codeInput?.focus();
	}

	/** Back to the first step. The password is forgotten. */
	async function startOver(why = '') {
		step = 'password';
		password = '';
		code = '';
		message = why;
		fields = {};
		await tick();
		passwordInput?.focus();
	}

	async function switchKind() {
		recovery = !recovery;
		code = '';
		message = '';
		fields = {};
		await tick();
		codeInput?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		if (step === 'code' && !code.trim()) {
			fields = { code: recovery ? 'Enter a recovery code.' : 'Enter the code from your app.' };
			message = '';
			await tick();
			codeInput?.focus();
			return;
		}

		pending = true;
		const result = await signIn(login, password, step === 'code' ? code.trim() : undefined);

		if (result.ok) {
			// The button keeps spinning until the next page replaces this one.
			await onSignedIn(result.setupRequired);
			return;
		}

		pending = false;
		attempt += 1;

		if (result.codeRequired) {
			if (codeStep) {
				await askForCode();
				return;
			}
			message = 'This account signs in with a code, which this page cannot ask for yet.';
			fields = {};
			password = '';
			return;
		}

		if (step === 'code') {
			// A name or password that is refused now was right a moment ago: it has changed since.
			if (result.credentials || result.fields.login || result.fields.password) {
				await startOver(result.message);
				return;
			}
			message = result.message;
			fields = result.fields;
			code = '';
			await tick();
			codeInput?.focus();
			return;
		}

		message = result.message;
		fields = result.fields;
		password = '';
		await tick();
		(fields.login ? loginInput : passwordInput)?.focus();
	}
</script>

{#if step === 'password'}
	<AuthHeading title="Sign in to Kurogane" description="Manage your game servers." />
{:else}
	<AuthHeading title={recovery ? 'Enter a recovery code' : 'Enter your code'}>
		{#if recovery}
			One of the codes you saved when you turned two-factor on. Each works once.
		{:else}
			The six digits your authenticator app shows for Kurogane.
		{/if}
	</AuthHeading>
{/if}

<form novalidate onsubmit={submit} class="flex flex-col gap-4">
	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}

	{#if step === 'password'}
		<Field.Field>
			<Field.Label for="{uid}-login">Username or email</Field.Label>
			<Input
				bind:ref={loginInput}
				bind:value={login}
				id="{uid}-login"
				name="login"
				type="text"
				autocomplete="username"
				autocapitalize="none"
				autocorrect="off"
				spellcheck={false}
				aria-required="true"
				aria-invalid={fields.login ? 'true' : undefined}
				aria-describedby={fields.login ? `${uid}-login-error` : undefined}
			/>
			{#if fields.login}
				<Field.Error id="{uid}-login-error">{fields.login}</Field.Error>
			{/if}
		</Field.Field>

		<Field.Field>
			<Field.Label for="{uid}-password">Password</Field.Label>
			<Input
				bind:ref={passwordInput}
				bind:value={password}
				id="{uid}-password"
				name="password"
				type="password"
				autocomplete="current-password"
				placeholder="Your password"
				aria-required="true"
				aria-invalid={fields.password ? 'true' : undefined}
				aria-describedby={fields.password ? `${uid}-password-error` : undefined}
			/>
			{#if fields.password}
				<Field.Error id="{uid}-password-error">{fields.password}</Field.Error>
			{/if}
		</Field.Field>

		<Button type="submit" loading={pending}>Sign in</Button>
	{:else}
		<Field.Field>
			<Field.Label for="{uid}-code">{recovery ? 'Recovery code' : 'Code'}</Field.Label>
			{#key recovery}
				<Input
					bind:ref={codeInput}
					bind:value={code}
					oninput={() => delete fields.code}
					id="{uid}-code"
					name="code"
					type="text"
					inputmode={recovery ? 'text' : 'numeric'}
					autocomplete={recovery ? 'off' : 'one-time-code'}
					autocapitalize="none"
					autocorrect="off"
					spellcheck={false}
					maxlength={recovery ? 64 : 12}
					placeholder={recovery ? undefined : '000 000'}
					class="font-mono"
					aria-required="true"
					aria-invalid={fields.code ? 'true' : undefined}
					aria-describedby={fields.code ? `${uid}-code-error` : undefined}
				/>
			{/key}
			{#if fields.code}
				<Field.Error id="{uid}-code-error">{fields.code}</Field.Error>
			{/if}
		</Field.Field>

		<Button type="submit" loading={pending}>Sign in</Button>

		<div class="flex flex-col items-start">
			<Button variant="link" class="px-0" onclick={switchKind}>
				{recovery ? 'Use a code from your app' : 'Use a recovery code instead'}
			</Button>
			<Button variant="link" class="px-0 text-text-secondary" onclick={() => startOver()}>
				Back to username and password
			</Button>
		</div>
	{/if}
</form>

{#if step === 'password'}
	<p class="text-[13px] text-text-secondary">
		No account? Ask the person who runs this panel for an invite.
	</p>
{:else}
	<p class="text-[13px] text-text-secondary">
		Lost your phone and your recovery codes? Ask the person who runs this panel to remove two-factor
		from your account.
	</p>
{/if}
