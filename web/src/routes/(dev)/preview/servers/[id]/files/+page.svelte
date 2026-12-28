<script lang="ts">
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

{#if data.content}
	{#key data.id}
		<data.content id={data.id} />
	{/key}
{/if}
