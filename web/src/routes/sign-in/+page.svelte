<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { leaveTo } from '#lib/auth/navigate.js';
	import { setupPath } from '#lib/auth/next.js';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import SignInForm from '#lib/features/sign-in/sign-in-form.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>{pageTitle('Sign in')}</title>
</svelte:head>

<AuthLayout>
	<SignInForm
		email={data.email}
		onSignedIn={(setupRequired) => leaveTo(setupRequired ? setupPath(data.next) : data.next)}
	/>
</AuthLayout>
