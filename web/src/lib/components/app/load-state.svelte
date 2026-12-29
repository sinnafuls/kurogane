<!-- What stands where a list will be: it is loading, it could not be loaded, or may not be. -->
<script lang="ts">
	import OctagonXIcon from '@lucide/svelte/icons/octagon-x';
	import type { Snippet } from 'svelte';
	import type { Failure } from '#lib/api/panel.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Empty from '#lib/components/ui/empty/index.js';
	import { Skeleton } from '#lib/components/ui/skeleton/index.js';

	interface Props {
		/** What is listed, such as "backups". */
		what: string;
		/** Set when it could not be loaded. */
		failure?: Failure;
		loading: boolean;
		onRetry: () => void;
		children: Snippet;
	}

	let { what, failure, loading, onRetry, children }: Props = $props();

	const forbidden = $derived(failure?.code === 'forbidden');
</script>

{#if failure}
	<Empty.Root class="border" role="alert">
		<Empty.Header>
			<Empty.Media variant="icon"><OctagonXIcon aria-hidden="true" /></Empty.Media>
			<Empty.Title>
				<h3>{forbidden ? `You cannot see the ${what}` : `Could not load the ${what}`}</h3>
			</Empty.Title>
			<Empty.Description>{failure.message}</Empty.Description>
		</Empty.Header>
		{#if !forbidden}
			<Empty.Content>
				<Button variant="secondary" onclick={onRetry}>Retry</Button>
			</Empty.Content>
		{/if}
	</Empty.Root>
{:else if loading}
	<div class="flex flex-col gap-3" aria-busy="true">
		<span class="sr-only" role="status">Loading the {what}</span>
		{#each [0, 1, 2] as row (row)}
			<Skeleton class="h-16 rounded-lg" />
		{/each}
	</div>
{:else}
	{@render children()}
{/if}
