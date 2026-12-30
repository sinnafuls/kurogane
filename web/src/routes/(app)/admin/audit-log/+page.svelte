<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { auditLogApi, watching, type AuditApi } from '#lib/api/accounts.js';
	import AuditView from '#lib/features/audit/audit-view.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	const watched = watching(auditLogApi, (failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	});
	const api: AuditApi = {
		...watched,
		page: async (query, signal) => {
			const result = await watched.page(query, signal);
			// The panel answers so to someone who is no longer an admin.
			if (!result.ok && result.code === 'not_found') missing = true;
			return result;
		}
	};
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('Audit log')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<AuditView {api} scope="panel" />
{/if}
