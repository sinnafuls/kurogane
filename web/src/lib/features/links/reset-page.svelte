<!--
	The page behind a password reset link. A reset signs nobody in: it ends every session of the
	account, and the person signs in with the new password. The token is held in this component
	only, and is gone when the page closes.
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
		api: Pick<LinksApi, 'reset' | 'acceptReset'>;
		signInHref: string;
		take?: TakeToken;
	}

	let { api, signInHref, take = takeToken }: Props = $props();

	const uid = $props.id();
	type FieldName = 'password' | 'repeat';

	let token = '';
	let view = $state<'checking' | 'form' | 'dead' | 'failed' | 'done'>('checking');
	let failure = $state('');
	let username = $state('');

	let password = $state('');
	let repeat = $state('');
	let pending = $state(false);
	let message = $state('');
	let fields = $state<Partial<Record<FieldName, string>>>({});
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let inputs = $state<Record<FieldName, HTMLInputElement | null>>({
		password: null,
		repeat: null
	});
	let doneHeading = $state<HTMLElement | null>(null);

	async function check() {
		view = 'checking';
		const result = token ? await api.reset(token) : undefined;
		if (result?.ok) {
			username = result.data.username;
			view = 'form';
			await tick();
			inputs.password?.focus();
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
		(known.password ? inputs.password : known.repeat ? inputs.repeat : null)?.focus();
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (pending) return;

		if (!password) {
			await fail('', { password: 'Choose a password.' });
			return;
		}
		const problem = passwordProblem(password);
		if (problem) {
			await fail('', { password: problem });
			return;
		}
		if (repeat !== password) {
			await fail('', { repeat: 'The two passwords are not the same.' });
			return;
		}

		pending = true;
		const result = await api.acceptReset(token, password);
		if (result.ok || result.code === 'not_found') {
			token = '';
			password = '';
			repeat = '';
			pending = false;
			view = result.ok ? 'done' : 'dead';
			await tick();
			doneHeading?.focus();
			return;
		}
		if (result.fields.password) await fail('', { password: result.fields.password });
		else await fail(result.message, {});
	}
</script>

{#if view === 'checking'}
	<AuthHeading title="Choose a new password" description="Checking your link." />
	<div class="flex flex-col gap-4" aria-hidden="true">
		<Skeleton class="h-(--control-height)" />
		<Skeleton class="h-(--control-height)" />
	</div>
	<span class="sr-only" role="status">Checking the link</span>
{:else if view === 'dead'}
	<LinkProblem
		title="This link does not work"
		description="It may have been used already or have expired. A reset link works once, for one day. Ask the person who runs this panel for a new one."
		{signInHref}
	/>
{:else if view === 'failed'}
	<LinkProblem
		title="Could not check the link"
		description={failure}
		{signInHref}
		onRetry={check}
	/>
{:else if view === 'done'}
	<AuthHeading
		bind:ref={doneHeading}
		title="Password changed"
		description="You were signed out everywhere, and your API keys and SFTP passwords were deleted. Sign in with your new password and make new ones where you need them. If two-factor is on, you still need a code."
	/>
	<Button href={signInHref}>Go to sign in</Button>
{:else}
	<AuthHeading title="Choose a new password">
		For the account <span class="break-all text-text">{username}</span>. It signs you out everywhere
		and deletes your API keys and SFTP passwords.
	</AuthHeading>

	<form novalidate onsubmit={submit} class="flex flex-col gap-4">
		{#if message}
			{#key attempt}
				<Alert.Root variant="destructive">
					<Alert.Description class="text-text">{message}</Alert.Description>
				</Alert.Root>
			{/key}
		{/if}

		<!-- Tells a password manager which account the new password belongs to. -->
		<input
			type="text"
			name="username"
			autocomplete="username"
			value={username}
			readonly
			tabindex="-1"
			aria-hidden="true"
			class="hidden"
		/>

		<Field.Field>
			<Field.Label for="{uid}-password">New password</Field.Label>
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
			<Field.Label for="{uid}-repeat">New password again</Field.Label>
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

		<Button type="submit" loading={pending}>Change password</Button>
	</form>
{/if}
