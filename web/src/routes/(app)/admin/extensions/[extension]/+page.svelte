<!-- The page an extension has for admins. -->
<script lang="ts">
	import { page } from '$app/state';
	import AdminExtension from '#lib/features/extensions/admin-extension.svelte';
</script>

{#key page.params.extension}
	<AdminExtension id={page.params.extension ?? ''} />
{/key}
