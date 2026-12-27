<script lang="ts" module>
	import type { NodeState } from '#lib/api/panel.js';
	import type { Tone } from '#lib/components/app/pill.svelte';

	// Pending is a node that has never enrolled, or whose certificate was revoked.
	const states: Record<NodeState, { label: string; tone: Tone }> = {
		online: { label: 'Online', tone: 'running' },
		offline: { label: 'Offline', tone: 'danger' },
		pending: { label: 'Not enrolled', tone: 'neutral' }
	};
</script>

<script lang="ts">
	import Pill from '#lib/components/app/pill.svelte';

	let { state }: { state: NodeState } = $props();

	const shown = $derived(states[state]);
</script>

<Pill tone={shown.tone} label={shown.label} />
