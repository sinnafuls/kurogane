<script lang="ts">
	import { auditLogApi, watching, type AuditApi } from '#lib/api/accounts.js';
	import AuditView from '#lib/features/audit/audit-view.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { undrawn } from '#lib/features/undrawn.js';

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
		<title>Audit log · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<ErrorPage status={404} />
{:else}
	<MainShell current="audit" breadcrumbs={[{ label: 'Admin' }, { label: 'Audit log' }]}>
		<AuditView {api} scope="panel" details={undrawn} />
	</MainShell>
{/if}
