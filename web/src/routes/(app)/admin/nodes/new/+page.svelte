<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import type { Failure } from '#lib/api/panel.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import AddNode from '#lib/features/nodes/add-node.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	// Someone who is not an admin is not told that this page exists.
	const admin = session.user.is_admin;

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if admin}
		<title>{pageTitle('Add node')}</title>
	{/if}
</svelte:head>

{#if !admin}
	<NotFound />
{:else}
	<PageHeader
		title="Add node"
		description="A node is a machine that runs game servers. It needs Docker and the Akagane daemon."
	/>
	<AddNode onFailure={watchSession} />
{/if}
