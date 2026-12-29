<script lang="ts">
	import { page } from '$app/state';
	import MembersPage from '#lib/features/members/members-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<MembersPage {id} />
{/key}
