<script lang="ts" module>
	import type { ServerState } from '#lib/types/server.js';

	type Tone = 'running' | 'warning' | 'danger' | 'neutral';

	const states: Record<ServerState, { label: string; tone: Tone }> = {
		installing: { label: 'Installing', tone: 'warning' },
		install_failed: { label: 'Install failed', tone: 'danger' },
		offline: { label: 'Offline', tone: 'neutral' },
		asleep: { label: 'Asleep', tone: 'neutral' },
		starting: { label: 'Starting', tone: 'warning' },
		running: { label: 'Running', tone: 'running' },
		stopping: { label: 'Stopping', tone: 'warning' },
		crashed: { label: 'Crashed', tone: 'danger' },
		unknown: { label: 'Unknown', tone: 'neutral' }
	};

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
	let { state }: { state: ServerState } = $props();

	const shown = $derived(states[state]);
	const tone = $derived(tones[shown.tone]);
</script>

<span
	class={[
		'inline-flex h-6 items-center gap-[7px] rounded-full border pr-2.5 pl-2 text-xs font-medium whitespace-nowrap',
		tone.pill
	]}
>
	<span class={['size-1.5 rounded-full ring-3', tone.dot]}></span>
	{shown.label}
</span>
