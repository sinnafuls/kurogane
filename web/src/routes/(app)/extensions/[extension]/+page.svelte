<!-- The page an extension has for whoever is signed in. -->
<script lang="ts">
	import { page } from '$app/state';
	import PersonExtension from '#lib/features/extensions/person-extension.svelte';
</script>

{#key page.params.extension}
	<PersonExtension id={page.params.extension ?? ''} />
{/key}
