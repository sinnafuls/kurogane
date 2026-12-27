<script lang="ts">
	/** Periodic-table tile. Only for the logo, node cards and template icons. */
	interface Props {
		symbol: string;
		number?: number;
		size?: 32 | 36 | 40 | 44;
		/** Copper outline, for the Kurogane logo. */
		accent?: boolean;
	}

	let { symbol, number, size = 36, accent = false }: Props = $props();

	const text = { 32: 'text-sm', 36: 'text-sm', 40: 'text-[15px]', 44: 'text-[17px]' };
</script>

<span
	aria-hidden="true"
	style:width="{size}px"
	style:height="{size}px"
	class={[
		'inline-flex shrink-0 flex-col items-center justify-center rounded-lg border bg-linear-to-b from-selected to-surface font-mono leading-none font-semibold',
		accent ? 'border-copper' : 'border-border-strong',
		text[size]
	]}
>
	{#if number !== undefined}
		<span class="text-[8px] font-normal text-text-secondary">{number}</span>
	{/if}
	{symbol}
</span>
