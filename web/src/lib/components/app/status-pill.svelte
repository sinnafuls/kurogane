<script lang="ts" module>
	import type { ServerState } from '#lib/types/server.js';
	import type { Tone } from './pill.svelte';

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
</script>

<script lang="ts">
	import Pill from './pill.svelte';

	let { state }: { state: ServerState } = $props();

	const shown = $derived(states[state]);
</script>

<Pill tone={shown.tone} label={shown.label} />
