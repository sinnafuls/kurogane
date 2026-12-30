<!--
	Setting two-factor up as a page of its own, for someone who has to before anything else:
	the panel refuses every other request until it is done.
-->
<script lang="ts">
	import { branding } from '#lib/branding.svelte.js';
	import type { TwoFactorSetupApi } from '#lib/api/accounts.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import AuthHeading from '#lib/features/sign-in/auth-heading.svelte';
	import TwoFactorSetup, { type SetupStep } from './two-factor-setup.svelte';

	interface Props {
		api: TwoFactorSetupApi;
		username: string;
		/** Called when two-factor is on and the recovery codes are saved. */
		onDone: () => void;
		onSignOut: () => void | Promise<void>;
		/**
		 * Asks the panel whether two-factor is still required of this session, and leaves the page
		 * when it is not, as when the person was made a user again. True means that they stay.
		 */
		stillRequired?: () => Promise<boolean>;
	}

	let { api, username, onDone, onSignOut, stillRequired }: Props = $props();

	let step = $state<SetupStep>('password');

	// Asked again when the person comes back to the window, as long as nothing has begun. A
	// setup that is under way may be finished, and the recovery codes stay until they are saved.
	function comeBack() {
		if (step !== 'password' || document.visibilityState !== 'visible') return;
		void stillRequired?.();
	}
</script>

<svelte:window onfocus={comeBack} />
<svelte:document onvisibilitychange={comeBack} />

<TwoFactorSetup
	{api}
	layout="page"
	doneLabel="Continue to {branding.name}"
	beforeBegin={stillRequired}
	{onDone}
	bind:step
>
	{#snippet header(title, description)}
		<AuthHeading {title}>
			{#if step === 'password'}
				This panel requires two-factor for your account. {description}
			{:else}
				{description}
			{/if}
		</AuthHeading>
	{/snippet}
</TwoFactorSetup>

{#if step !== 'codes'}
	<p class="flex flex-wrap items-center gap-x-1 text-[13px] text-text-secondary">
		<span>Signed in as <span class="break-all text-text">{username}</span>.</span>
		<Button variant="link" class="h-auto px-0 pointer-coarse:min-h-11" onclick={() => onSignOut()}>
			Sign out
		</Button>
	</p>
{/if}
