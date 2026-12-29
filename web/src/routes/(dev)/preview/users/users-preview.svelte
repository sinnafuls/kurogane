<!--
	The users page of design 23 with sample data, and the dialogs the design does not show.
	Loaded only under `vite dev`. `?state=` shows the other states: last-admin, rules-fail,
	loading, error.
-->
<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import UsersView from '#lib/features/users/users-view.svelte';
	import PreviewShell from '../account/preview-shell.svelte';
	import { sampleUsers, sin } from '../account/sample.js';

	const variants = [
		{ state: null, label: 'Ready' },
		{ state: 'last-admin', label: 'Only one admin' },
		{ state: 'rules-fail', label: 'Rules not saved' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'error', label: 'Error' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const api = sampleUsers(variant);
</script>

<svelte:head>
	<title>Users · Kurogane</title>
</svelte:head>

<PreviewShell
	current="users"
	breadcrumbs={[{ label: 'Admin' }, { label: 'Users' }]}
	{variants}
	user={sin}
>
	<UsersView
		{api}
		viewer={sin}
		accountHref={resolve('/(dev)/preview/account')}
		onSelfChanged={() => toast('In the app you would now lose the admin pages.')}
	/>
</PreviewShell>
