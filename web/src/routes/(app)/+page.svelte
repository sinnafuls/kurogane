<script lang="ts">
	import ServerIcon from '@lucide/svelte/icons/server';
	import PageHeader from '#lib/components/app/page-header.svelte';
	import * as Empty from '#lib/components/ui/empty/index.js';
</script>

<svelte:head>
	<title>Servers · Kurogane</title>
</svelte:head>

<PageHeader title="Servers" description="The game servers you can manage." />

<Empty.Root class="border">
	<Empty.Header>
		<Empty.Media variant="icon"><ServerIcon aria-hidden="true" /></Empty.Media>
		<Empty.Title><h2>No servers yet</h2></Empty.Title>
		<Empty.Description>This version of Kurogane cannot create servers yet.</Empty.Description>
	</Empty.Header>
</Empty.Root>
