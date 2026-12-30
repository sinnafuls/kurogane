<!--
	Recovery codes, shown once. They can be copied or downloaded, and the way on is closed until
	the person says they have saved them. The codes live only in this component.
-->
<script lang="ts">
	import { branding } from '#lib/branding.svelte.js';
	import CopyIcon from '@lucide/svelte/icons/copy';
	import DownloadIcon from '@lucide/svelte/icons/download';
	import { copyText } from '#lib/clipboard.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import { Checkbox } from '#lib/components/ui/checkbox/index.js';

	interface Props {
		codes: string[];
		/** What the button that goes on says. */
		doneLabel?: string;
		/** Buttons in a row at the end, as in a dialog, or one under the other. */
		layout?: 'dialog' | 'page';
		onSaved: () => void;
	}

	let { codes, doneLabel = 'Done', layout = 'dialog', onSaved }: Props = $props();

	const uid = $props.id();
	let saved = $state(false);

	const asText = $derived(codes.join('\n'));

	function download() {
		const lines = [
			`${branding.name} recovery codes`,
			`Made on ${new Date().toISOString().slice(0, 10)}. Each code signs you in once.`,
			'',
			...codes,
			''
		];
		const url = URL.createObjectURL(new Blob([lines.join('\n')], { type: 'text/plain' }));
		const link = document.createElement('a');
		link.href = url;
		link.download = 'kurogane-recovery-codes.txt';
		link.click();
		// The browser has taken the file by the next turn of the loop.
		setTimeout(() => URL.revokeObjectURL(url));
	}
</script>

<div class="flex flex-col gap-4">
	<ul
		aria-label="Recovery codes"
		class="flex flex-wrap gap-x-6 gap-y-1.5 rounded-md border border-border bg-well px-4 py-3 font-mono text-[13px] leading-5"
	>
		{#each codes as code (code)}
			<li class="wrap-anywhere">{code}</li>
		{/each}
	</ul>

	<div class="flex flex-wrap gap-2">
		<Button variant="secondary" onclick={() => copyText(asText, 'Recovery codes')}>
			<CopyIcon aria-hidden="true" />Copy
		</Button>
		<Button variant="secondary" onclick={download}>
			<DownloadIcon aria-hidden="true" />Download
		</Button>
	</div>

	<p class="text-[13px] leading-5 text-text-secondary">
		Keep them somewhere other than your phone, such as a password manager. They are not shown again,
		and each one signs you in once when you cannot use your app.
	</p>

	<label
		for="{uid}-saved"
		class="flex min-h-6 items-center gap-2.5 text-sm pointer-coarse:min-h-11"
	>
		<Checkbox id="{uid}-saved" bind:checked={saved} />
		I have saved these codes
	</label>

	<div
		class={layout === 'dialog' ? 'flex flex-col pt-1 sm:flex-row sm:justify-end' : 'flex flex-col'}
	>
		<Button disabled={!saved} aria-describedby="{uid}-saved" onclick={onSaved}>{doneLabel}</Button>
	</div>
</div>
