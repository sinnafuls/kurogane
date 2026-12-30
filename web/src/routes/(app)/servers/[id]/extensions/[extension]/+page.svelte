<!-- A page an extension has for each server. The layout says when there is no such page. -->
<script lang="ts">
	import { page } from '$app/state';
	import LoadState from '#lib/components/app/load-state.svelte';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import { visibleText } from '#lib/components/app/untrusted-text.svelte';
	import { getServerContext } from '#lib/features/console/server-context.svelte.js';
	import ExtensionFrame from '#lib/features/extensions/extension-frame.svelte';

	const context = getServerContext();

	const slot = $derived(context.tab(page.params.extension ?? ''));
</script>

<PageHeader
	title={visibleText(slot?.title ?? 'Extension')}
	description={slot ? `From the extension ${visibleText(slot.name)}.` : ''}
	level={2}
/>
<LoadState
	what="extension"
	failure={context.extensions ? undefined : context.extensionsFailure}
	loading={!context.extensions}
	onRetry={context.loadExtensions}
>
	{#if slot}
		{#key slot.page}
			<ExtensionFrame
				page={slot.page}
				extension={slot.extension}
				name={slot.name}
				title={slot.title}
				place="server.tab"
				serverId={context.id}
				permissions={context.loaded.permissions}
			/>
		{/key}
	{/if}
</LoadState>
