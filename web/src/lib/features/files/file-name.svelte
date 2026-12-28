<!--
	A file name, which whoever can write to the server chose. Characters that hide or reorder
	text are shown as their code, so that "evil\u202Etxt.jar" cannot pass for a text file.
-->
<script lang="ts" module>
	const hidden =
		/([\p{Cc}\u00ad\u061c\u115f\u1160\u180e\u200b-\u200f\u2028-\u202e\u2060-\u2064\u2066-\u206f\u3164\ufeff\uffa0\ufff9-\ufffb]+)/u;

	const code = (character: string) =>
		`U+${character.codePointAt(0)!.toString(16).toUpperCase().padStart(4, '0')}`;

	/** The same as plain text, for labels and messages. */
	export function visibleName(name: string): string {
		return name
			.split(hidden)
			.map((part, index) => (index % 2 ? [...part].map((c) => `[${code(c)}]`).join('') : part))
			.join('');
	}
</script>

<script lang="ts">
	let { name }: { name: string } = $props();

	const parts = $derived(name.split(hidden));
</script>

<bdi class="whitespace-pre">
	{#each parts as part, index (index)}{#if index % 2}{#each [...part] as character, at (at)}<span
					class="mx-px rounded-sm border border-warning/40 px-0.5 font-mono text-[11px] text-warning"
				>
					{code(character)}
				</span>{/each}{:else}{part}{/if}{/each}
</bdi>
