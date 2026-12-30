<!-- Where an invite link leads: `/invite#<token>`. -->
<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { resolve } from '$app/paths';
	import { linksApi } from '#lib/api/accounts.js';
	import { leaveTo } from '#lib/auth/navigate.js';
	import { setupPath } from '#lib/auth/next.js';
	import InvitePage from '#lib/features/links/invite-page.svelte';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';

	const home = resolve('/(app)');
</script>

<svelte:head>
	<title>{pageTitle('Join')}</title>
</svelte:head>

<AuthLayout>
	<InvitePage
		api={linksApi}
		signInHref={resolve('/sign-in')}
		onSignedIn={(setupRequired) => leaveTo(setupRequired ? setupPath(home) : home)}
	/>
</AuthLayout>
