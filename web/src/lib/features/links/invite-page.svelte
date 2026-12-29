<!--
	The page behind an invite link: the person chooses a username and a password and is signed
	in. The token is held in this component only, and is gone when the page closes.
-->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import type { LinksApi } from '#lib/api/accounts.js';
	import { PASSWORD_HINT, passwordProblem } from '#lib/auth/password.js';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Field from '#lib/components/ui/field/index.js';
	import { Input } from '#lib/components/ui/input/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import AuthHeading from '#lib/features/sign-in/auth-heading.svelte';
	import LinkProblem from './link-problem.svelte';
	import { takeToken, type TakeToken } from './token.js';

	interface Props {
		api: Pick<LinksApi, 'invite' | 'acceptInvite'>;
		signInHref: string;
		/** Called once the account exists and its first session has begun. */
		onSignedIn: (setupRequired: boolean) => void | Promise<void>;
		take?: TakeToken;
	}

	let { api, signInHref, onSignedIn, take = takeToken }: Props = $props();

	const uid = $props.id();
	type FieldName = 'username' | 'password' | 'repeat';

	let token = '';
	let view = $state<'checking' | 'form' | 'dead' | 'taken' | 'failed'>('checking');
	let failure = $state('');
	let email = $state('');

	let username = $state('');
	let password = $state('');
	let repeat = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<FieldName, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let inputs = $state<Record<FieldName, HTMLInputElement | null>>({
		username: null,
		password: null,
		repeat: null
	});

	async function check() {
		view = 'checking';
		const result = token ? await api.invite(token) : undefined;
		if (result?.ok) {
			email = result.data.email;
			view = 'form';
			await tick();
			inputs.username?.focus();
		} else if (!result || result.code === 'not_found') {
			token = '';
			view = 'dead';
		} else {
			failure = result.message;
			view = 'failed';
		}
	}

	onMount(async () => {
		token = await take();
		await check();
	});

	async function fail(text: string, known: Partial<Record<FieldName, string>>) {
		pending = false;
		message = text;
		fields = known;
		attempt += 1;
		await tick();
		const first = (['username', 'password', 'repeat'] as const).find((name) => known[name]);
		if (first) inputs[first]?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		const name = username.trim();
		const known: Partial<Record<FieldName, string>> = {};
		if (!name) known.username = 'Choose a username.';
		if (!password) known.password = 'Choose a password.';
		else if (passwordProblem(password)) known.password = passwordProblem(password);
		else if (repeat !== password) known.repeat = 'The two passwords are not the same.';
		if (Object.keys(known).length > 0) {
			await fail('', known);
			return;
		}

		pending = true;
		const result = await api.acceptInvite(token, name, password);
		if (result.ok) {
			token = '';
			password = '';
			repeat = '';
			// The button keeps spinning until the next page replaces this one.
			const flags = result.data as { two_factor_setup_required?: boolean };
			await onSignedIn(flags.two_factor_setup_required === true);
			return;
		}

		if (result.code === 'not_found') {
			token = '';
			password = '';
			repeat = '';
			pending = false;
			view = 'dead';
			return;
		}
		if (result.code === 'conflict') {
			// The address got an account while the invite was open.
			token = '';
			password = '';
			repeat = '';
			pending = false;
			view = 'taken';
			return;
		}
		if (result.code === 'name_taken') {
			await fail('', { username: 'Someone already has this username.' });
			return;
		}
		const refused: Partial<Record<FieldName, string>> = {};
		if (result.fields.username) refused.username = result.fields.username;
		if (result.fields.password) refused.password = result.fields.password;
		await fail(Object.keys(refused).length > 0 ? '' : result.message, refused);
	}
</script>

{#if view === 'checking'}
	<AuthHeading title="Join Kurogane" description="Checking your invite." />
	<div class="flex flex-col gap-4" aria-hidden="true">
		<Skeleton class="h-(--control-height)" />
		<Skeleton class="h-(--control-height)" />
		<Skeleton class="h-(--control-height)" />
	</div>
	<span class="sr-only" role="status">Checking the invite</span>
{:else if view === 'dead'}
	<LinkProblem
		title="This invite does not work"
		description="It may have been used already, have expired or been withdrawn. Ask the person who sent it for a new one."
		{signInHref}
	/>
{:else if view === 'taken'}
	<LinkProblem
		title="You already have an account"
		description="The address you were invited with has an account by now, so this invite made none. Sign in with that account."
		{signInHref}
	/>
{:else if view === 'failed'}
	<LinkProblem
		title="Could not check the invite"
		description={failure}
		{signInHref}
		onRetry={check}
	/>
{:else}
	<AuthHeading title="Join Kurogane">
		You were invited as <span class="break-all text-text">{email}</span>. Choose how you sign in.
	</AuthHeading>

	<form novalidate onsubmit={submit} class="flex flex-col gap-4">
		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}

		<Field.Field>
			<Field.Label for="{uid}-username">Username</Field.Label>
			<Input
				bind:ref={inputs.username}
				bind:value={username}
				oninput={() => delete fields.username}
				id="{uid}-username"
				name="username"
				type="text"
				autocomplete="username"
				autocapitalize="none"
				autocorrect="off"
				spellcheck={false}
				aria-required="true"
				aria-invalid={fields.username ? 'true' : undefined}
				aria-describedby={fields.username ? `${uid}-username-error` : undefined}
			/>
			{#if fields.username}
				<Field.Error id="{uid}-username-error">{fields.username}</Field.Error>
			{/if}
		</Field.Field>

		<Field.Field>
			<Field.Label for="{uid}-password">Password</Field.Label>
			<Input
				bind:ref={inputs.password}
				bind:value={password}
				oninput={() => delete fields.password}
				id="{uid}-password"
				name="password"
				type="password"
				autocomplete="new-password"
				aria-required="true"
				aria-invalid={fields.password ? 'true' : undefined}
				aria-describedby="{uid}-password-hint{fields.password ? ` ${uid}-password-error` : ''}"
			/>
			<Field.Description id="{uid}-password-hint">{PASSWORD_HINT}</Field.Description>
			{#if fields.password}
				<Field.Error id="{uid}-password-error">{fields.password}</Field.Error>
			{/if}
		</Field.Field>

		<Field.Field>
			<Field.Label for="{uid}-repeat">Password again</Field.Label>
			<Input
				bind:ref={inputs.repeat}
				bind:value={repeat}
				oninput={() => delete fields.repeat}
				id="{uid}-repeat"
				name="repeat"
				type="password"
				autocomplete="new-password"
				aria-required="true"
				aria-invalid={fields.repeat ? 'true' : undefined}
				aria-describedby={fields.repeat ? `${uid}-repeat-error` : undefined}
			/>
			{#if fields.repeat}
				<Field.Error id="{uid}-repeat-error">{fields.repeat}</Field.Error>
			{/if}
		</Field.Field>

		<Button type="submit" loading={pending}>Create account</Button>
	</form>

	<p class="text-[13px] text-text-secondary">
		Already have an account?
		<a href={signInHref} class="text-text underline underline-offset-4">Sign in</a>
	</p>
{/if}
