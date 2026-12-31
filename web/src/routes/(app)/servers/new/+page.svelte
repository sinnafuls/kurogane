<script lang="ts">
	import { pageTitle } from '#lib/branding.svelte.js';
	import { resolve } from '$app/paths';
	import BoxesIcon from '@lucide/svelte/icons/boxes';
	import NetworkIcon from '@lucide/svelte/icons/network';
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import { onMount } from 'svelte';
	import {
		listNodes,
		listTemplateGroups,
		listTemplates,
		type Failure,
		type Node,
		type Template,
		type TemplateGroup
	} from '#lib/api/panel.js';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';
	import NewServerForm from '#lib/features/servers/new-server-form.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';

	const session = getSession();
	const admin = session.user.is_admin;
	const home = resolve('/(app)');

	/** `missing` when the panel says there is no such page for this viewer. */
	let status = $state<'loading' | 'ready' | 'error' | 'missing'>('loading');
	let templates = $state.raw<Template[]>([]);
	let groups = $state.raw<TemplateGroup[]>([]);
	let nodes = $state.raw<Node[]>([]);

	let request: AbortController | undefined;

	async function load() {
		request?.abort();
		const own = (request = new AbortController());
		status = 'loading';
		const [templateList, nodeList, groupList] = await Promise.all([
			listTemplates(own.signal),
			listNodes(own.signal),
			listTemplateGroups(own.signal)
		]);
		if (own.signal.aborted) return;

		const failed = [templateList, nodeList, groupList].find((result) => !result.ok);
		if (failed && !failed.ok) {
			if (failed.code === 'unauthenticated') session.ended();
			else status = failed.code === 'not_found' ? 'missing' : 'error';
			return;
		}
		if (templateList.ok) {
			// The form starts on the first, which is Paper. A new template does not replace it.
			const rank = (item: Template) =>
				item.source !== 'native' ? 2 : item.slug === 'minecraft-paper' ? 0 : 1;
			templates = templateList.data.items.toSorted((a, b) => rank(a) - rank(b));
		}
		if (nodeList.ok) nodes = nodeList.data.items;
		if (groupList.ok) groups = groupList.data;
		status = 'ready';
	}

	// Someone who is not an admin is not told that this page exists, and nothing is asked for.
	onMount(() => {
		if (admin) void load();
		return () => request?.abort();
	});

	const missing = $derived(!admin || status === 'missing');

	function watchSession(failure: Failure) {
		if (failure.code === 'unauthenticated') session.ended();
	}
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{pageTitle('New server')}</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<PageHeader title="New server" description="Pick a game, name it and choose its limits." />

	{#if status === 'loading'}
		<div class="flex flex-wrap items-start gap-6" aria-busy="true">
			<div class="flex min-w-0 flex-[2_1_520px] flex-col gap-8">
				<Skeleton class="h-[104px] w-full max-w-[220px] rounded-lg" />
				<Skeleton class="h-16 w-full rounded-lg" />
				<Skeleton class="h-28 w-full rounded-lg" />
			</div>
			<Skeleton class="h-80 min-w-0 flex-[1_1_300px] rounded-lg" />
			<span class="sr-only">Loading templates and nodes</span>
		</div>
	{:else if status === 'error'}
		<Empty.Root class="border" role="alert">
			<Empty.Header>
				<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>Could not load templates and nodes</h2></Empty.Title>
				<Empty.Description>
					The panel did not answer. Check your connection and try again.
				</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				<Button variant="secondary" onclick={load}>Retry</Button>
			</Empty.Content>
		</Empty.Root>
	{:else if nodes.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><NetworkIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No nodes yet</h2></Empty.Title>
				<Empty.Description>
					A server runs on a node, and this panel has none. Add a node, give it ports, then come
					back.
				</Empty.Description>
			</Empty.Header>
			<Empty.Content>
				<Button href={resolve('/(app)/admin/nodes')}>Go to nodes</Button>
			</Empty.Content>
		</Empty.Root>
	{:else if templates.length === 0}
		<Empty.Root class="border">
			<Empty.Header>
				<Empty.Media variant="icon"><BoxesIcon aria-hidden="true" /></Empty.Media>
				<Empty.Title><h2>No templates</h2></Empty.Title>
				<Empty.Description>This panel has no template to create a server from.</Empty.Description>
			</Empty.Header>
		</Empty.Root>
	{:else}
		<NewServerForm {templates} {groups} {nodes} onFailure={watchSession} />
	{/if}
{/if}
