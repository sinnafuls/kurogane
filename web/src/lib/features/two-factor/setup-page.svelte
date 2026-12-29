<!--
	Setting two-factor up as a page of its own, for someone who has to before anything else:
	the panel refuses every other request until it is done.
-->
<script lang="ts">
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
	}

	let { api, username, onDone, onSignOut }: Props = $props();

	let step = $state<SetupStep>('password');
</script>

<TwoFactorSetup {api} layout="page" doneLabel="Continue to Kurogane" {onDone} bind:step>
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
