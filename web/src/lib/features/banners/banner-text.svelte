<!-- A banner's text. Every piece of it is an element or a text node that Svelte makes. -->
<script lang="ts">
	import { parse, type Part } from './markdown.js';

	let { text }: { text: string } = $props();

	const parts = $derived(parse(text));
</script>

<!-- No white space between the pieces, or it would be shown. -->
<!-- prettier-ignore -->
{#snippet draw(list: Part[])}{#each list as part, index (index)}{#if typeof part === 'string'}{part}{:else if part.kind === 'bold'}<strong class="font-semibold">{@render draw(part.parts)}</strong>{:else if part.kind === 'italic'}<em>{@render draw(part.parts)}</em>{:else if part.kind === 'code'}<code class="rounded-sm bg-well px-1 font-mono text-[12px]">{part.text}</code>{:else if part.kind === 'break'}<br />{:else}<a href={part.href} target={part.external ? '_blank' : undefined} rel={part.external ? 'noopener noreferrer' : undefined} class="rounded-sm underline underline-offset-2 hover:text-text">{@render draw(part.parts)}</a>{/if}{/each}{/snippet}

{@render draw(parts)}
