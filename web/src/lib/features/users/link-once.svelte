<!-- A one-time link, shown once for the admin to copy and send, or said to have been sent. -->
<script lang="ts">
	import type { Link } from '#lib/api/accounts.js';
	import { fullTime } from '#lib/features/files/format.js';
	import CopyField from '#lib/features/sftp/copy-field.svelte';

	let { link }: { link: Link } = $props();

	const until = $derived(fullTime.format(Date.parse(link.expires_at)));
</script>

<div class="flex flex-col gap-2">
	{#if link.url === null}
		<p class="text-[13px] leading-5 text-text-secondary">
			The link was sent by email. It works once, until {until}. A letter that does not arrive can be
			made again.
		</p>
	{:else}
		<CopyField label="Link" value={link.url} />
		<p class="text-[13px] leading-5 text-text-secondary">
			It works once, until {until}. Send it yourself, over a channel you trust: whoever opens the
			link first gets the account.
		</p>
	{/if}
</div>
