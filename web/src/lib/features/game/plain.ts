// Text of many lines that a game wrote. It is shown as text, never as markup, with characters
// that hide or reorder it written out as their code.
import { visibleName } from '#lib/features/files/file-name.svelte';

export const plain = (text: string) =>
	text
		.split(/\r?\n/)
		.map((line) => (line.trim() ? visibleName(line.replaceAll('\t', '    ')) : ''))
		.join('\n');
