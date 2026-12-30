<!-- What an extension may do, in plain words. -->
<script lang="ts">
	import type { Grant } from '#lib/api/extensions.js';
	import Pill from '#lib/components/app/pill.svelte';
	import UntrustedText from '#lib/components/app/untrusted-text.svelte';
	import { grantWords } from './words.js';

	interface Props {
		grants: Grant[];
		/** Those an update adds, which are marked. */
		added?: Grant[];
		label: string;
	}

	let { grants, added = [], label }: Props = $props();
</script>

{#if grants.length === 0}
	<p class="text-[13px] text-text-secondary">It asks for no access.</p>
{:else}
	<ul aria-label={label} class="flex list-disc flex-col gap-0.5 pl-5 text-[13px]">
		{#each grants as grant (grant)}
			<li class="wrap-anywhere">
				<UntrustedText text={grantWords(grant)} />
				{#if added.includes(grant)}
					<Pill tone="warning" label="New" />
				{/if}
			</li>
		{/each}
	</ul>
{/if}
