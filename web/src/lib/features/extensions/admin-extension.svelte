<!-- The `admin.page` of one extension. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { extensionsApi, type Extensions } from '#lib/api/extensions.js';
	import type { Failure } from '#lib/api/panel.js';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import NotFound from '#lib/features/shell/not-found.svelte';
	import { getSession } from '#lib/features/shell/session.js';
	import ExtensionFrame from './extension-frame.svelte';
	import SafeMode from './safe-mode.svelte';

	let { id }: { id: string } = $props();

	const session = getSession();

	let list = $state.raw<Extensions>();
	let failure = $state.raw<Failure>();
	// Someone who is not an admin is not told that this page exists.
	let refused = $state(!session.user.is_admin);

	const extension = $derived(list?.installed.find((one) => one.id === id));
	const slot = $derived(extension?.slots.find((one) => one.slot === 'admin.page'));
	const missing = $derived(
		refused || (list !== undefined && (!slot || (!extension?.enabled && !list.safe_mode)))
	);
	const title = $derived(visibleText(slot?.title ?? 'Extension'));

	async function load() {
		failure = undefined;
		const result = await extensionsApi.list();
		if (result.ok) list = result.data;
		else if (result.code === 'unauthenticated') session.ended();
		else if (result.code === 'not_found') refused = true;
		else failure = result;
	}

	onMount(() => {
		if (!refused) void load();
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
		<PageHeader
			{title}
			description={extension ? `From the extension ${visibleText(extension.name)}.` : ''}
		/>
		<LoadState what="extension" {failure} loading={!list} onRetry={load}>
			{#if list?.safe_mode}
				<SafeMode />
			{:else if extension && slot}
				<ExtensionFrame
					page="/extension-files/{extension.hash}/{slot.page}"
					extension={extension.id}
					name={extension.name}
					title={slot.title}
					place="admin.page"
					permissions={[]}
				/>
			{/if}
		</LoadState>
	</div>
{/if}
