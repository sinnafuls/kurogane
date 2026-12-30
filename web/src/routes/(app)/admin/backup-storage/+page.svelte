<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { watching } from '#lib/api/accounts.js';
	import { storageApi, type StorageApi } from '#lib/api/data.js';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import StorageList from '#lib/features/storage/storage-list.svelte';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const watched = watching(storageApi('admin'), (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: StorageApi = {
		...watched,
		list: async (signal) => {
			const result = await watched.list(signal);
			// The panel answers so to someone who is no longer an admin.
			if (!result.ok && result.code === 'not_found') missing = true;
			return result;
		}
	};
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Backup storage')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<StorageList
		{api}
		title="Backup storage"
		description="S3-compatible storage that every server may keep its backups in."
		level={1}
	/>
{/if}
