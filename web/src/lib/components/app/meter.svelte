<script lang="ts">
	interface Props {
		value: number;
		max: number;
		/** Read out by screen readers, such as "Memory used". */
		label: string;
	}

	let { value, max, label }: Props = $props();

	const percent = $derived(max > 0 ? Math.min(100, Math.max(0, (value / max) * 100)) : 0);
</script>

<div
	role="meter"
	aria-label={label}
	aria-valuemin={0}
	aria-valuemax={100}
	aria-valuenow={Math.round(percent)}
	class="h-1 overflow-hidden rounded-xs bg-border"
>
	<div class={['h-full', percent >= 80 ? 'bg-warning' : 'bg-text']} style:width="{percent}%"></div>
</div>
