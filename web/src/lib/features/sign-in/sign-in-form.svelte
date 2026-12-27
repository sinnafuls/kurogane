<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { signIn, type SignInField } from '#lib/auth/session.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';

	interface Props {
		/** Called once the panel has accepted the sign-in. */
		onSignedIn: () => void | Promise<void>;
	}

	let { onSignedIn }: Props = $props();

	const uid = $props.id();

	let login = $state('');
	let password = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<SignInField, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let loginInput = $state<HTMLInputElement | null>(null);
	let passwordInput = $state<HTMLInputElement | null>(null);

	onMount(() => loginInput?.focus());

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		pending = true;
		const result = await signIn(login, password);

		if (result.ok) {
			// The button keeps spinning until the next page replaces this one.
			await onSignedIn();
			return;
		}

		pending = false;
		message = result.message;
		fields = result.fields;
		attempt += 1;
		password = '';
		await tick();
		passwordInput?.focus();
	}
</script>

<form novalidate onsubmit={submit} class="flex flex-col gap-4">
	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}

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
			class="h-10 bg-surface pointer-coarse:h-11"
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
			class="h-10 bg-surface pointer-coarse:h-11"
		/>
		{#if fields.password}
			<Field.Error id="{uid}-password-error">{fields.password}</Field.Error>
		{/if}
	</Field.Field>

	<Button type="submit" size="lg" loading={pending} class="text-[15px]">Sign in</Button>
</form>
