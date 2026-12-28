<script lang="ts">
	import { page } from '$app/state';
	import FilesPage from '#lib/features/files/files-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<FilesPage {id} />
{/key}
