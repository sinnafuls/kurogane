<!--
	The sign-in tile. It starts as a still image and becomes a slowly turning 3D tile when
	the screen is wide, WebGL works and motion is welcome. Nothing here delays the form.
-->
<script lang="ts">
	import type { Component } from 'svelte';
	import { MediaQuery } from 'svelte/reactivity';
	import IronTileStatic from './iron-tile-static.svelte';

	type Scene = Component<{ active: boolean; onReady: () => void; onLost: () => void }>;

	/** Stop drawing after this long without input. */
	const IDLE_MS = 60_000;

	// The width at which the sign-in page shows this tile at all (Tailwind `lg`).
	const wide = new MediaQuery('min-width: 64rem', false);
	const reducedMotion = new MediaQuery('prefers-reduced-motion: reduce', true);

	let Scene = $state.raw<Scene | null>(null);
	let broken = $state(false);
	let ready = $state(false);
	let stage = $state<HTMLElement | null>(null);

	let tabVisible = $state(true);
	let onScreen = $state(true);
	let idle = $state(false);

	const wanted = $derived(wide.current && !reducedMotion.current && !broken);
	const mounted = $derived(wanted && Scene !== null);
	const active = $derived(tabVisible && onScreen && !idle);

	function hasWebGL(): boolean {
		try {
			const context = document.createElement('canvas').getContext('webgl2');
			context?.getExtension('WEBGL_lose_context')?.loseContext();
			return context !== null;
		} catch {
			return false;
		}
	}

	// Fetch the 3D code once the page has settled, and only if it will be used.
	$effect(() => {
		if (!wanted || Scene) return;

		let cancelled = false;
		const load = () => {
			if (cancelled) return;
			if (!hasWebGL()) {
				broken = true;
				return;
			}
			import('./iron-tile-3d.svelte').then(
				(module) => {
					if (!cancelled) Scene = module.default;
				},
				() => {
					broken = true;
				}
			);
		};

		if ('requestIdleCallback' in window) {
			const handle = requestIdleCallback(load, { timeout: 1500 });
			return () => {
				cancelled = true;
				cancelIdleCallback(handle);
			};
		}
		const handle = setTimeout(load, 200);
		return () => {
			cancelled = true;
			clearTimeout(handle);
		};
	});

	// Watch for the three reasons to stop drawing: hidden tab, off-screen, nobody there.
	$effect(() => {
		if (!mounted || !stage) return;

		const controller = new AbortController();
		const options = { signal: controller.signal, passive: true };

		let timer: ReturnType<typeof setTimeout>;
		const touched = () => {
			idle = false;
			clearTimeout(timer);
			timer = setTimeout(() => (idle = true), IDLE_MS);
		};
		touched();
		for (const type of ['pointermove', 'pointerdown', 'keydown', 'wheel', 'touchstart', 'scroll']) {
			window.addEventListener(type, touched, options);
		}

		const seeTab = () => (tabVisible = document.visibilityState === 'visible');
		seeTab();
		document.addEventListener('visibilitychange', seeTab, options);

		const observer = new IntersectionObserver(([entry]) => (onScreen = entry.isIntersecting));
		observer.observe(stage);

		return () => {
			controller.abort();
			clearTimeout(timer);
			observer.disconnect();
			ready = false;
		};
	});
</script>

<!-- The stage has a fixed size, so nothing moves when the 3D tile takes over. -->
<div
	bind:this={stage}
	class="relative flex size-[420px] max-w-full items-center justify-center"
	data-tile={mounted && ready ? (active ? 'turning' : 'paused') : 'still'}
>
	<div class={['transition-opacity duration-200 ease-out', mounted && ready && 'opacity-0']}>
		<IronTileStatic />
	</div>

	{#if mounted && Scene}
		<div class="pointer-events-none absolute inset-0" aria-hidden="true">
			<svelte:boundary onerror={() => (broken = true)}>
				<Scene {active} onReady={() => (ready = true)} onLost={() => (broken = true)} />
			</svelte:boundary>
		</div>
	{/if}
</div>
