<!-- The extensions, for admins. -->
<script lang="ts">
	import type { Failure } from '#lib/api/panel.js';
	import ExtensionsView from '#lib/features/extensions/extensions-view.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	let missing = $state(!session.user.is_admin);

	/** The panel answers `not_found` to someone who is no longer an admin. */
	const failed = (failure: Failure) => {
		if (failure.code === 'unauthenticated') session.ended();
	};
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>Extensions · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<div class="mx-auto flex w-full max-w-[1036px] flex-col gap-6">
		<ExtensionsView onFailure={failed} />
	</div>
{/if}
