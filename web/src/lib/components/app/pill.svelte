<!-- A state as a word with a dot. The colour never stands alone. -->
<script lang="ts" module>
	export type Tone = 'running' | 'warning' | 'danger' | 'neutral';

	const tones: Record<Tone, { pill: string; dot: string }> = {
		running: { pill: 'border-running/24 bg-running/8', dot: 'bg-running ring-running/16' },
		warning: { pill: 'border-warning/24 bg-warning/8', dot: 'bg-warning ring-warning/16' },
		danger: { pill: 'border-danger/24 bg-danger/8', dot: 'bg-danger ring-danger/16' },
		neutral: {
			pill: 'border-border text-text-secondary',
			dot: 'bg-text-tertiary ring-text-tertiary/16'
		}
	};
</script>

<script lang="ts">
	let { tone, label }: { tone: Tone; label: string } = $props();

	const shown = $derived(tones[tone]);
</script>

<span
	class={[
		'inline-flex h-6 items-center gap-[7px] rounded-full border pr-2.5 pl-2 text-xs font-medium whitespace-nowrap',
		shown.pill
	]}
>
	<span class={['size-1.5 rounded-full ring-3', shown.dot]}></span>
	{label}
</span>
