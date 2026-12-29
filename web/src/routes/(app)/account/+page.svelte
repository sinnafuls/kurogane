<script lang="ts">
	import { accountApi, watching } from '#lib/api/accounts.js';
	import AccountView from '#lib/features/account/account-view.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { undrawn } from '#lib/features/undrawn.js';

	const session = getSession();

	const api = watching(accountApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
</script>

<svelte:head>
	<title>Account · Kurogane</title>
</svelte:head>

<MainShell breadcrumbs={[{ label: 'Account' }]}>
	<AccountView {api} user={session.user} dialogs={undrawn} />
</MainShell>
