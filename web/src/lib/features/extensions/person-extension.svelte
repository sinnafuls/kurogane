<!-- The `person.page` of one extension. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { extensionsApi, type ExtensionSlot } from '#lib/api/extensions.js';
	import type { Failure } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import ExtensionFrame from './extension-frame.svelte';

	let { id }: { id: string } = $props();

	const session = getSession();

	let list = $state.raw<ExtensionSlot[]>();
	let failure = $state.raw<Failure>();

	const slot = $derived(list?.find((one) => one.extension === id));
	const missing = $derived(list !== undefined && !slot);
	const title = $derived(visibleText(slot?.title ?? 'Extension'));

	async function load() {
		failure = undefined;
		const result = await extensionsApi.ofPerson();
		if (result.ok) list = result.data.items;
		else if (result.code === 'unauthenticated') session.ended();
		else failure = result;
	}

	onMount(() => {
		void load();
	});
</script>

<svelte:head>
	<!-- The not-found page brings its own title. -->
	{#if !missing}
		<title>{title} · Kurogane</title>
	{/if}
</svelte:head>

{#if missing}
	<NotFound />
{:else}
	<div class="mx-auto flex w-full max-w-[1036px] flex-col gap-6">
		<PageHeader {title} description={slot ? `From the extension ${visibleText(slot.name)}.` : ''} />
		<LoadState what="extension" {failure} loading={!list} onRetry={load}>
			{#if slot}
				<ExtensionFrame
					page={slot.page}
					extension={slot.extension}
					name={slot.name}
					title={slot.title}
					place="person.page"
					permissions={[]}
				/>
			{/if}
		</LoadState>
	</div>
{/if}
