<script lang="ts">
	import { leaveTo } from '#lib/auth/navigate.js';
	import { setupPath } from '#lib/auth/next.js';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import SignInForm from '#lib/features/sign-in/sign-in-form.svelte';
	import { undrawn } from '#lib/features/undrawn.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>Sign in · Kurogane</title>
</svelte:head>

<AuthLayout>
	<SignInForm
		codeStep={undrawn}
		onSignedIn={(setupRequired) =>
			leaveTo(undrawn && setupRequired ? setupPath(data.next) : data.next)}
	/>
</AuthLayout>
