<script lang="ts">
	import { page } from '$app/state';
	import TemplateEditorPage from '#lib/features/templates/template-editor-page.svelte';

	// `?from=` names the version a new template starts as a copy of.
	const from = $derived(page.url.searchParams.get('from') ?? undefined);
</script>

{#key from}
	<TemplateEditorPage {from} />
{/key}
