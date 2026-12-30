<script lang="ts">
	import { page } from '$app/state';
	import ServerPage from '#lib/features/console/server-page.svelte';
	import SoftwareView from '#lib/features/software/software-view.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<ServerPage {id} page="software" title="Software" permission="startup.read">
		{#snippet children(server, failed)}
			<SoftwareView {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
