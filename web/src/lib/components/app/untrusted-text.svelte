<!--
	Text that somebody outside the panel wrote, such as the names and descriptions in an
	imported egg. Line breaks become spaces, and characters that hide or reorder text are shown
	as their code. It is never read as markup.
-->
<script lang="ts" module>
	import { visibleName } from '#lib/features/files/file-name.svelte';

	const oneLine = (text: string) => text.replace(/[ \t]*[\r\n]+[ \t]*|\t+/g, ' ').trim();

	/** The same as plain text, for labels and messages. */
	export function visibleText(text: string): string {
		return visibleName(oneLine(text));
	}
</script>

<script lang="ts">
	import FileName from '#lib/features/files/file-name.svelte';

	let { text }: { text: string } = $props();
</script>

<FileName name={oneLine(text)} />
