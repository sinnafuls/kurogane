<script lang="ts">
	import { page } from '$app/state';
	import TemplateEditorPage from '#lib/features/templates/template-editor-page.svelte';

	const id = $derived(page.params.id ?? '');
</script>

<TemplateEditorPage {id} />
