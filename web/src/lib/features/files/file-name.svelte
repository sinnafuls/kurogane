<!--
	A file name, which whoever can write to the server chose. Characters that hide or reorder
	text are shown as their code, so that "evil\u202Etxt.jar" cannot pass for a text file.
-->
<script lang="ts" module>
	// Where one of these characters belongs to an emoji, it is left alone.
	const emoji = String.raw`(?<=[\p{Extended_Pictographic}\p{Emoji_Modifier}\ufe0f])\u200d(?=\p{Extended_Pictographic})|(?<=\p{Emoji})[\ufe0e\ufe0f]|(?<=\u{1f3f4}[\u{e0020}-\u{e007e}]*)[\u{e0020}-\u{e007f}]`;
	// Controls, format and ignorable characters, the blank braille pattern, and every space but
	// the ordinary one.
	const unseen = String.raw`[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}\u2800\ufff9-\ufffb]|(?! )\p{Zs}`;
	const hidden = new RegExp(`((?:(?!${emoji})(?:${unseen}))+)`, 'u');

	/** Text and, at the odd indexes, characters to show as their code. */
	const split = (name: string) =>
		// A name of spaces alone would leave nothing to see or to press.
		/^ +$/.test(name) ? ['', name, ''] : name.split(hidden);

	const code = (character: string) =>
		`U+${character.codePointAt(0)!.toString(16).toUpperCase().padStart(4, '0')}`;

	/** The same as plain text, for labels and messages. */
	export function visibleName(name: string): string {
		return split(name)
			.map((part, index) => (index % 2 ? [...part].map((c) => `[${code(c)}]`).join('') : part))
			.join('');
	}
</script>

<script lang="ts">
	let { name }: { name: string } = $props();

	const parts = $derived(split(name));
</script>

<!-- Runs of spaces stay. Whether a long name wraps is up to what holds it. -->
<bdi class="[white-space-collapse:preserve]">
	{#each parts as part, index (index)}{#if index % 2}{#each [...part] as character, at (at)}<span
					class="mx-px rounded-sm border border-warning/40 px-0.5 font-mono text-[11px] text-warning"
				>
					{code(character)}
				</span>{/each}{:else}{part}{/if}{/each}
</bdi>
