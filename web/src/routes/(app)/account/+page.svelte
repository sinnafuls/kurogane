<script lang="ts">
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { accountApi, sshKeysApi, watching } from '#lib/api/accounts.js';
	import { storageApi } from '#lib/api/data.js';
	import { canSendEmail } from '#lib/auth/session.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import AccountView from '#lib/features/account/account-view.svelte';
	import SshKeys from '#lib/features/account/ssh-keys.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import StorageList from '#lib/features/storage/storage-list.svelte';

	const session = getSession();

	const ended = (failure: { code: string }) => {
		if (failure.code === 'unauthenticated') session.ended();
	};
	const api = watching(accountApi, ended);
	const sshKeys = watching(sshKeysApi, ended);
	const storage = watching(storageApi('account'), ended);

	// Undefined until the panel has said, so that the page does not claim either meanwhile.
	let email = $state<boolean>();
	onMount(async () => {
		email = await canSendEmail();
	});
</script>

<svelte:head>
	<title>Account · Kurogane</title>
</svelte:head>

<MainShell breadcrumbs={[{ label: 'Account' }]}>
	<AccountView {api} user={session.user} {email} />
	<div class="mx-auto mt-1 flex w-full max-w-[832px] flex-col gap-6">
		<SshKeys api={sshKeys} />
		<StorageList
			api={storage}
			title="Backup storage"
			description="Your own S3-compatible storage, for the backups of servers you own."
			own
		/>
		<div>
			<Button variant="secondary" href={resolve('/(app)/account/activity')}>Your activity</Button>
		</div>
	</div>
</MainShell>
