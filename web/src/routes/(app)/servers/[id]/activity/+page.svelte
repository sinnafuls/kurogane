<script lang="ts">
	import { page } from '$app/state';
	import ActivityPage from '#lib/features/audit/activity-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<ActivityPage {id} />
{/key}
