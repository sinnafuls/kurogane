<!--
	The page behind a password reset link, with sample data. It is not drawn. Loaded only under
	`vite dev`. `?state=` shows the other states: dead, error, loading. A password under 12
	characters is refused.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import ResetPage from '#lib/features/links/reset-page.svelte';
	import AuthLayout from '#lib/features/sign-in/auth-layout.svelte';
	import PreviewStates from '../account/preview-states.svelte';
	import { sampleLinks } from '../account/sample.js';

	const variants = [
		{ state: null, label: 'Valid link' },
		{ state: 'dead', label: 'Dead link' },
		{ state: 'error', label: 'Panel unreachable' },
		{ state: 'loading', label: 'Checking' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const api = sampleLinks(variant);
</script>

<svelte:head>
	<title>New password · Kurogane</title>
</svelte:head>

<AuthLayout>
	<ResetPage {api} signInHref={resolve('/(dev)/preview/sign-in')} take={async () => 'sample'} />
</AuthLayout>
<PreviewStates {variants} class="px-6 pb-4" />
