<!--
	The page behind a link that confirms an email address. Nothing is confirmed until the button
	is pressed, so that a mail scanner that opens the link does nothing. The token is held in
	this component only, and is gone when the page closes.
-->
<script lang="ts">
	import { onMount, tick } from 'svelte';
	import type { LinksApi } from '#lib/api/accounts.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import * as Alert from '#lib/components/ui/alert/index.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import AuthHeading from '#lib/features/sign-in/auth-heading.svelte';
	import LinkProblem from './link-problem.svelte';
	import { takeToken, type TakeToken } from './token.js';

	interface Props {
		api: Pick<LinksApi, 'confirmation' | 'confirmEmail'>;
		signInHref: string;
		/** Where someone goes once the address is confirmed. */
		homeHref: string;
		take?: TakeToken;
	}

	let { api, signInHref, homeHref, take = takeToken }: Props = $props();

	let token = '';
	let view = $state<'checking' | 'form' | 'dead' | 'taken' | 'failed' | 'done'>('checking');
	let failure = $state('');
	let username = $state('');
	let email = $state('');
	let pending = $state(false);
	let message = $state('');
	// Changes with every failure, so the same message twice in a row is announced twice.
	let attempt = $state(0);

	let doneHeading = $state<HTMLElement | null>(null);

	async function check() {
		view = 'checking';
		const result = token ? await api.confirmation(token) : undefined;
		if (result?.ok) {
			username = result.data.username;
			email = result.data.email;
			view = 'form';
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

	async function confirm() {
		if (pending) return;
		pending = true;
		const result = await api.confirmEmail(token);
		pending = false;
		if (result.ok || result.code === 'not_found' || result.code === 'conflict') {
			token = '';
			if (!result.ok) failure = result.message;
			view = result.ok ? 'done' : result.code === 'conflict' ? 'taken' : 'dead';
			await tick();
			doneHeading?.focus();
			return;
		}
		message = result.message;
		attempt += 1;
	}
</script>

{#if view === 'checking'}
	<AuthHeading title="Confirm your address" description="Checking your link." />
	<div class="flex flex-col gap-4" aria-hidden="true">
		<Skeleton class="h-(--control-height)" />
	</div>
	<span class="sr-only" role="status">Checking the link</span>
{:else if view === 'dead'}
	<LinkProblem
		title="This link does not work"
		description="It may have been used already, have expired or been replaced. Ask for a new one on your account page."
		{signInHref}
	/>
{:else if view === 'taken'}
	<LinkProblem title="This address is taken" description={failure} {signInHref} />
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
		title="Address confirmed"
		description="A forgotten password can now be reset by a letter to it."
	/>
	<Button href={homeHref}>Continue</Button>
{:else}
	<AuthHeading title="Confirm your address">
		<span class="break-all text-text">{visibleText(email)}</span> becomes the address of the account
		<span class="break-all text-text">{visibleText(username)}</span>.
	</AuthHeading>

	{#if message}
		{#key attempt}
			<Alert.Root variant="destructive">
				<Alert.Description class="text-text">{message}</Alert.Description>
			</Alert.Root>
		{/key}
	{/if}
	<Button loading={pending} onclick={confirm}>Confirm address</Button>
{/if}
