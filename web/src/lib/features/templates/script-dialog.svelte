<!--
	A template's install script, to read. It comes from whoever wrote the template, so
	characters that hide or reorder text are shown as their code.
-->
<script lang="ts">
	import CopyIcon from '@lucide/svelte/icons/copy';
	import { copyText } from '#lib/clipboard.js';
	import { Button } from '#lib/components/ui/button/index.js';
	import * as Dialog from '#lib/components/ui/dialog/index.js';
	import { visibleName } from '#lib/features/files/file-name.svelte';
	import { plural } from './api.js';

	interface Props {
		open: boolean;
		script: string;
		/** Whether the template asks for it to run as root. */
		root: boolean;
	}

	let { open = $bindable(false), script, root }: Props = $props();

	const lines = $derived(script.replace(/\r\n?/g, '\n').replace(/\n$/, '').split('\n'));
	const shown = $derived(
		lines.map((line) => visibleName(line.replace(/\t/g, '    ')) || ' ').join('\n')
	);
</script>

<Dialog.Root bind:open>
	<Dialog.Content class="flex max-h-[calc(100svh-2rem)] flex-col sm:max-w-3xl">
		<Dialog.Header>
			<Dialog.Title>Install script</Dialog.Title>
			<Dialog.Description>
				{plural(lines.length, 'line')}. It runs once in its own container when a server is
				installed, {root ? 'as root' : 'without root'}. Change it in the YAML, under
				<span class="font-mono">install.script</span>.
			</Dialog.Description>
		</Dialog.Header>

		<!-- The tab stop is deliberate: a region that scrolls must be reachable by keyboard. -->
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<pre
			tabindex="0"
			aria-label="Install script"
			class="min-h-24 flex-1 overflow-auto rounded-md border border-border bg-well p-3.5 font-mono text-[13px] leading-[22px]">{shown}</pre>

		<Dialog.Footer>
			<Button variant="outline" onclick={() => void copyText(script, 'Script')}>
				<CopyIcon aria-hidden="true" />Copy
			</Button>
			<Button variant="secondary" onclick={() => (open = false)}>Close</Button>
		</Dialog.Footer>
	</Dialog.Content>
</Dialog.Root>
