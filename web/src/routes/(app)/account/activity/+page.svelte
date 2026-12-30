<script lang="ts">
	import { resolve } from '$app/paths';
	import { accountActivityApi, watching } from '#lib/api/accounts.js';
	import AuditView from '#lib/features/audit/audit-view.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const api = watching(accountActivityApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
</script>

<svelte:head>
	<title>Your activity · Kurogane</title>
</svelte:head>

<AuditView {api} scope="account" />
