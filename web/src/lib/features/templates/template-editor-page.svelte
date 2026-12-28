<!--
	The template editor, fed by the panel: one version of a template, or a new template when
	no version is named. Only admins have it.
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { toast } from 'svelte-sonner';
	import type { Failure } from '#lib/api/panel.js';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import ErrorPage from '#lib/features/shell/error-page.svelte';
	import MainShell from '#lib/features/shell/main-shell.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import { templatesApi } from './api.js';
	import { templateHrefs } from './hrefs.js';
	import TemplateEditorView from './template-editor-view.svelte';

	interface Props {
		/** The version to open. Left out, a new template is written. */
		id?: string;
		/** For a new template: the version it starts as a copy of. */
		from?: string;
	}

	let { id, from }: Props = $props();

	const session = getSession();
	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	const admin = session.user.is_admin;
	const title = $derived(id === undefined ? 'New template' : 'Edit template');

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if admin}
		<title>{title} · Kurogane</title>
	{/if}
</svelte:head>

{#if !admin}
	<ErrorPage status={404} />
{:else}
	<MainShell
		current="templates"
		breadcrumbs={[{ label: 'Templates', href: templateHrefs.list }, { label: title }]}
	>
		<TemplateEditorView
			api={templatesApi}
			hrefs={templateHrefs}
			{id}
			{from}
			onFailure={watchSession}
			onCreated={async (details) => {
				toast(`${visibleText(details.template.name)} created`);
				await goto(templateHrefs.list);
			}}
			onShown={async (shown) => {
				// Every save makes a version with an address of its own. Going back does not
				// walk through the versions.
				if (shown !== id) {
					await goto(templateHrefs.edit(shown), { replace: true, reset: false });
				}
			}}
		/>
	</MainShell>
{/if}
