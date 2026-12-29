<!--
	The page behind an invite link, with sample data. It is not drawn. Loaded only under
	`vite dev`. `?state=` shows the other states: dead, taken, error, loading. The username `sin`
	is taken, and a password under 12 characters is refused.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import InvitePage from '#lib/features/links/invite-page.svelte';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import PreviewStates from '../account/preview-states.svelte';
	import { sampleLinks } from '../account/sample.js';

	const variants = [
		{ state: null, label: 'Valid link' },
		{ state: 'dead', label: 'Dead link' },
		{ state: 'taken', label: 'Address has an account' },
		{ state: 'error', label: 'Panel unreachable' },
		{ state: 'loading', label: 'Checking' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const api = sampleLinks(variant);
</script>

<svelte:head>
	<title>Join · Kurogane</title>
</svelte:head>

<AuthLayout>
	<InvitePage
		{api}
		signInHref={resolve('/(dev)/preview/sign-in')}
		take={async () => 'sample'}
		onSignedIn={() => void toast('Account created. The app would open now.')}
	/>
</AuthLayout>
<PreviewStates {variants} class="px-6 pb-4" />
