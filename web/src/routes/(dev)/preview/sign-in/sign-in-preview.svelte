<!--
	Signing in with sample data, with the code step that design 26 does not show. Loaded only
	under `vite dev`. Any name and password lead to the code step; the password `wrong` and the
	code `000000` are refused. `?state=limited` refuses every code for asking too often.
-->
<script lang="ts">
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import SignInForm from '#lib/features/sign-in/sign-in-form.svelte';
	import PreviewStates from '../account/preview-states.svelte';
	import { sampleSignIn } from '../account/sample.js';

	const variants = [
		{ state: null, label: 'Two-factor on' },
		{ state: 'limited', label: 'Too many attempts' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const signIn = sampleSignIn(variant);
</script>

<svelte:head>
	<title>Sign in · Kurogane</title>
</svelte:head>

<AuthLayout>
	<SignInForm {signIn} onSignedIn={() => void toast('Signed in. The app would open now.')} />
</AuthLayout>
<PreviewStates {variants} class="px-6 pb-4" />
