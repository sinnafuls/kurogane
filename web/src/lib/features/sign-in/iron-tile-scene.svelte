<script lang="ts">
	import { T, useTask, useThrelte } from '@threlte/core';
	import { onMount } from 'svelte';
	import {
		BoxGeometry,
		CanvasTexture,
		Color,
		MeshStandardMaterial,
		SRGBColorSpace,
		type Mesh
	} from 'three';
	import { drawTileFace } from './iron-tile-face.js';

	interface Props {
		/** False while nobody can see the tile or nobody is using the page: nothing is drawn. */
		active: boolean;
		/** The first frame is on screen. */
		onReady: () => void;
		/** The browser took the WebGL context away. */
		onLost: () => void;
	}

	let { active, onReady, onLost }: Props = $props();

	const { canvas, renderer, invalidate } = useThrelte();

	// One scene unit is 100 CSS pixels, and the camera sits where the still tile's CSS
	// perspective puts the eye, so the first frame lands exactly on the still image.
	const DISTANCE = 12;
	const VIEW = 4.2;
	const FOV = (2 * Math.atan(VIEW / 2 / DISTANCE) * 180) / Math.PI;
	const TILT = (-14 * Math.PI) / 180;
	const START = (-28 * Math.PI) / 180;
	/** One turn in 48 seconds. */
	const SPEED = (2 * Math.PI) / 48;

	const style = getComputedStyle(canvas);
	const token = (name: string) => new Color(style.getPropertyValue(name).trim());
	const copper = token('--accent');
	const daylight = token('--text');

	const geometry = new BoxGeometry(3, 3, 0.44);
	// Light enough to take the copper when it faces the light, near black when it does not.
	const edge = new MeshStandardMaterial({
		color: token('--text-secondary'),
		metalness: 0.3,
		roughness: 0.45
	});
	// The face shows its own drawing at every angle (the emissive map, at full strength
	// of the drawing's colours) and takes only a faint copper sheen from the light.
	const face = new MeshStandardMaterial({
		color: token('--border-strong'),
		emissive: new Color().setScalar(1),
		emissiveIntensity: 0.9,
		metalness: 0.35,
		roughness: 0.6
	});
	// Box faces in order: right, left, top, bottom, front, back.
	const materials = [edge, edge, edge, edge, face, face];

	let mesh = $state.raw<Mesh>();
	let textured = $state(false);
	let frames = 0;

	onMount(() => {
		let texture: CanvasTexture | undefined;
		let gone = false;

		void drawTileFace(canvas)
			.then((drawing) => {
				if (gone) return;
				texture = new CanvasTexture(drawing);
				texture.colorSpace = SRGBColorSpace;
				texture.anisotropy = Math.min(8, renderer.capabilities.getMaxAnisotropy());
				face.map = texture;
				face.emissiveMap = texture;
				face.needsUpdate = true;
				textured = true;
				invalidate();
			})
			.catch(onLost);

		canvas.addEventListener('webglcontextlost', onLost);

		return () => {
			gone = true;
			canvas.removeEventListener('webglcontextlost', onLost);
			texture?.dispose();
			geometry.dispose();
			edge.dispose();
			face.dispose();
			renderer.dispose();
		};
	});

	// Rendering is on demand: frames are drawn only while this task runs.
	useTask(
		(delta) => {
			if (!mesh || !textured) return;
			mesh.rotation.y += delta * SPEED;
			frames += 1;
			if (frames === 2) onReady();
		},
		{ running: () => active }
	);
</script>

<T.PerspectiveCamera makeDefault fov={FOV} near={1} far={30} position.z={DISTANCE} />

<T.AmbientLight color={daylight} intensity={0.2} />
<!-- The one copper light, low on the right, catching whichever edge faces it. -->
<T.DirectionalLight color={copper} intensity={6} position={[9, 1.5, 3.2]} />

<T.Group rotation.x={TILT}>
	<T.Mesh
		bind:ref={mesh}
		{geometry}
		material={materials}
		visible={textured}
		oncreate={(ref) => {
			ref.rotation.y = START;
		}}
	/>
</T.Group>
