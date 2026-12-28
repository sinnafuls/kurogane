<!--
	The template editor with sample data. It is not drawn. Loaded only under `vite dev`.
	`?state=new|copy|native|older|conflict|yaml-error|root|missing|error|loading` shows the other
	states; `?id=` and `?from=` open a template of the sample list.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import { toast } from 'svelte-sonner';
	import TemplateEditorView from '#lib/features/templates/template-editor-view.svelte';
	import { previewHrefs } from '../hrefs.js';
	import PreviewShell from '../preview-shell.svelte';
	import { sampleTemplates, valheim, valheimOld } from '../sample.js';

	const variants = [
		{ state: null, label: 'Edit' },
		{ state: 'new', label: 'New' },
		{ state: 'copy', label: 'Copy' },
		{ state: 'native', label: 'Built in' },
		{ state: 'older', label: 'Older version' },
		{ state: 'conflict', label: 'Changed meanwhile' },
		{ state: 'yaml-error', label: 'YAML mistake' },
		{ state: 'root', label: 'Runs as root' },
		{ state: 'missing', label: 'Missing' },
		{ state: 'error', label: 'Error' },
		{ state: 'loading', label: 'Loading' }
	];

	const params = untrack(() => page.url.searchParams);
	const variant = params.get('state');
	const api = sampleTemplates(variant);

	const byState: Record<string, { id?: string; from?: string }> = {
		new: {},
		copy: { from: 'minecraft-paper-v4' },
		native: { id: 'minecraft-paper-v4' },
		older: { id: valheimOld.id },
		root: { id: 'factorio-v5' }
	};
	const chosen =
		params.has('id') || params.has('from')
			? { id: params.get('id') ?? undefined, from: params.get('from') ?? undefined }
			: (byState[variant ?? ''] ?? { id: valheim.id });

	let id = $state(chosen.id);
</script>

<svelte:head>
	<title>Template · Kurogane</title>
</svelte:head>

<PreviewShell
	breadcrumbs={[
		{ label: 'Templates', href: previewHrefs.list },
		{ label: id ? 'Edit template' : 'New template' }
	]}
	{variants}
>
	<TemplateEditorView
		{api}
		hrefs={previewHrefs}
		{id}
		from={chosen.from}
		onCreated={async (details) => {
			toast(`${details.template.name} created`);
			await goto(previewHrefs.list);
		}}
		onShown={(shown) => {
			id = shown;
		}}
	/>
</PreviewShell>
