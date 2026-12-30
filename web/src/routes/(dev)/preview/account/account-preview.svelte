<!--
	The account page of design 25 with sample data, and the dialogs the design does not show.
	Loaded only under `vite dev`. `?state=` shows the other states: empty, required, user, limit,
	loading, error. The password `wrong` and the code `000000` are refused.
-->
<script lang="ts">
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import AccountView from '#lib/features/account/account-view.svelte';
	import PreviewShell from './preview-shell.svelte';
	import { sampleAccount, sin } from './sample.js';

	const variants = [
		{ state: null, label: 'Admin' },
		{ state: 'user', label: 'User' },
		{ state: 'empty', label: 'Two-factor off, no keys' },
		{ state: 'required', label: 'Two-factor required' },
		{ state: 'limit', label: 'Key limit' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'error', label: 'Error' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	let user = $state.raw(variant === 'user' ? { ...sin, is_admin: false } : sin);
	// svelte-ignore state_referenced_locally
	const api = sampleAccount(variant, user);
</script>

<svelte:head>
	<title>Account · Kurogane</title>
</svelte:head>

<PreviewShell breadcrumbs={[{ label: 'Account' }]} {variants} {user}>
	<AccountView {api} {user} email onUserChanged={(next) => (user = next)} />
</PreviewShell>
