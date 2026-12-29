<!-- A one-time link, shown once for the admin to copy and send. -->
<script lang="ts">
	import type { Link } from '#lib/api/accounts.js';
	import { fullTime } from '#lib/features/files/format.js';
	import CopyField from '#lib/features/sftp/copy-field.svelte';

	let { link }: { link: Link } = $props();
</script>

<div class="flex flex-col gap-2">
	<CopyField label="Link" value={link.url} />
	<p class="text-[13px] leading-5 text-text-secondary">
		It works once, until {fullTime.format(Date.parse(link.expires_at))}. Send it yourself, over a
		channel you trust: Kurogane sends no email, and whoever opens the link first gets the account.
	</p>
</div>
