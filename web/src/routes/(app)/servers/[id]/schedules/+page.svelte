<script lang="ts">
	import { schedulesApi } from '#lib/api/data.js';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import SchedulesView from '#lib/features/schedules/schedules-view.svelte';

	const context = getServerContext();
	const api = schedulesApi(context.id);
</script>

<SchedulesView
	{api}
	server={context.loaded}
	onFailure={context.failed}
	actions={context.extensions?.actions}
/>
