<script lang="ts">
	import { page } from '$app/state';
	import ServerLayout from '#lib/features/console/server-layout.svelte';
	import type { LayoutProps } from './$types';

	let { children }: LayoutProps = $props();

	const id = $derived(page.params.id ?? '');
</script>

<!-- Another server is another page: nothing of the first one carries over. -->
{#key id}
	<ServerLayout {id}>
		{@render children()}
	</ServerLayout>
{/key}
