<script lang="ts">
	import { page } from '$app/state';
	import SftpPage from '#lib/features/sftp/sftp-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

{#key id}
	<SftpPage {id} />
{/key}
