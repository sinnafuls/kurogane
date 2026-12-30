<!-- A state as a word in its colour. The word says it all, so the colour never stands alone. -->
<script lang="ts" module>
	export type Tone = 'running' | 'warning' | 'danger' | 'neutral';

	const tones: Record<Tone, string> = {
		running: 'text-running',
		warning: 'text-warning',
		danger: 'text-danger',
		neutral: 'text-text-secondary'
	};
</script>

<script lang="ts">
	let { tone, label }: { tone: Tone; label: string } = $props();
</script>

<span class={['text-[13px] leading-5 font-medium whitespace-nowrap', tones[tone]]}>{label}</span>
