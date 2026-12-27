<!--
	Everything that needs three.js. Only `iron-tile.svelte` imports this file, with a
	dynamic import, so no other page and no phone downloads it.
-->
<script lang="ts">
	import { Canvas } from '@threlte/core';
	import { NoToneMapping, WebGLRenderer } from 'three';
	import IronTileScene from './iron-tile-scene.svelte';

	interface Props {
		active: boolean;
		onReady: () => void;
		onLost: () => void;
	}

	let { active, onReady, onLost }: Props = $props();
</script>

<!-- Pixel ratio is capped at 1.5, and the integrated GPU is enough for one tile. -->
<Canvas
	dpr={[1, 1.5]}
	shadows={false}
	toneMapping={NoToneMapping}
	createRenderer={(canvas) =>
		new WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: 'low-power' })}
>
	<IronTileScene {active} {onReady} {onLost} />
</Canvas>
