<script lang="ts">
	import { accountApi, watching } from '#lib/api/accounts.js';
	import { storageApi } from '#lib/api/data.js';
	import AccountView from '#lib/features/account/account-view.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import StorageList from '#lib/features/storage/storage-list.svelte';

	const session = getSession();

	const ended = (failure: { code: string }) => {
		if (failure.code === 'unauthenticated') session.ended();
	};
	const api = watching(accountApi, ended);
	const storage = watching(storageApi('account'), ended);
</script>

<svelte:head>
	<title>Account · Kurogane</title>
</svelte:head>

<MainShell breadcrumbs={[{ label: 'Account' }]}>
	<AccountView {api} user={session.user} />
	<div class="mx-auto mt-6 w-full max-w-[832px]">
		<StorageList
			api={storage}
			title="Backup storage"
			description="Your own S3-compatible storage, for the backups of servers you own."
			own
		/>
	</div>
</MainShell>
