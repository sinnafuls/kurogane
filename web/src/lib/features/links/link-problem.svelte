<!-- What a one-time link shows when it cannot be used, or could not be checked. -->
<script lang="ts">
	import { Button } from '#lib/components/ui/button/index.js';
	import AuthHeading from '#lib/features/sign-in/auth-heading.svelte';

	interface Props {
		title: string;
		description: string;
		signInHref: string;
		/** Given when asking again may help, as after a lost connection. */
		onRetry?: () => void;
	}

	let { title, description, signInHref, onRetry }: Props = $props();
</script>

<AuthHeading {title} {description} />
<div class="flex flex-col gap-2">
	{#if onRetry}
		<Button onclick={onRetry}>Try again</Button>
	{/if}
	<Button variant={onRetry ? 'outline' : 'default'} href={signInHref}>Go to sign in</Button>
</div>
