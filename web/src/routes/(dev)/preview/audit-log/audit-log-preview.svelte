<!--
	The audit log of design 24 with sample data, and the entry dialog the design does not show.
	Loaded only under `vite dev`. `?state=` shows the other states: empty, many, loading, error,
	and slow, where every search with text is given up.
-->
<script lang="ts">
	import { page } from '$app/state';
	import { untrack } from 'svelte';
	import AuditView from '#lib/features/audit/audit-view.svelte';
	import PreviewShell from '../account/preview-shell.svelte';
	import { sampleAudit, sin } from '../account/sample.js';

	const variants = [
		{ state: null, label: 'Ready' },
		{ state: 'empty', label: 'Empty' },
		{ state: 'many', label: 'More than 10,000' },
		{ state: 'loading', label: 'Loading' },
		{ state: 'error', label: 'Error' },
		{ state: 'slow', label: 'Slow search' }
	];

	const variant = untrack(() => page.url.searchParams.get('state'));
	const api = sampleAudit(variant);
</script>

<svelte:head>
	<title>Audit log · Kurogane</title>
</svelte:head>

<PreviewShell
	current="audit"
	breadcrumbs={[{ label: 'Admin' }, { label: 'Audit log' }]}
	{variants}
	user={sin}
>
	<AuditView {api} scope="panel" />
</PreviewShell>
