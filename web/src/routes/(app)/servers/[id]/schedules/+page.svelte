<script lang="ts">
	import { page } from '$app/state';
	import { schedulesApi } from '#lib/api/data.js';
	import SchedulesView from '#lib/features/schedules/schedules-view.svelte';
	import ServerPage from '#lib/features/console/server-page.svelte';

	const id = $derived(page.params.id ?? '');
	// Made once for a server: the page is drawn again with every look at it.
	const api = $derived(schedulesApi(id));
</script>

{#key id}
	<ServerPage {id} page="schedules" title="Schedules" permission="schedules.read">
		{#snippet children(server, failed)}
			<SchedulesView {api} {server} onFailure={failed} />
		{/snippet}
	</ServerPage>
{/key}
