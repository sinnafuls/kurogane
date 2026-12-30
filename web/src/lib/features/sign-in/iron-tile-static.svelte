<!--
	The Kurogane element tile as a still image, drawn with CSS. It is what phones, browsers
	without WebGL and people who prefer reduced motion see, and what everyone sees until the
	3D tile has drawn its first frame. Its pose is the 3D tile's starting pose.
-->
<script lang="ts">
	import { branding } from '#lib/branding.svelte.js';
</script>

<div class="stage" aria-hidden="true">
	<div class="tile">
		<div class="face front">
			<span class="number font-mono">26</span>
			<span class="name">
				<span class="symbol font-mono">Fe</span>
				<span class="word">{branding.name}</span>
			</span>
		</div>
		<div class="face right"></div>
		<div class="face top"></div>
		<div class="face bottom"></div>
		<div class="face left"></div>
	</div>
</div>

<style>
	.stage {
		width: 300px;
		height: 300px;
		perspective: 1200px;
	}

	.tile {
		position: relative;
		width: 300px;
		height: 300px;
		transform-style: preserve-3d;
		transform: rotateX(14deg) rotateY(-28deg);
	}

	.face {
		position: absolute;
		box-sizing: border-box;
		backface-visibility: hidden;
	}

	.front {
		inset: 0;
		display: flex;
		flex-direction: column;
		justify-content: space-between;
		padding: 24px;
		border: 1.5px solid var(--accent);
		border-radius: 4px;
		background:
			repeating-linear-gradient(
				92deg,
				color-mix(in srgb, var(--text) 2.2%, transparent) 0 1px,
				color-mix(in srgb, var(--background) 3%, transparent) 1px 3px
			),
			linear-gradient(140deg, var(--border-strong) 0%, var(--selected) 45%, var(--surface) 100%);
		transform: translateZ(22px);
	}

	.number {
		font-size: 24px;
		line-height: 28px;
		color: var(--text-secondary);
	}

	.name {
		display: flex;
		flex-direction: column;
		gap: 8px;
	}

	.symbol {
		font-size: 124px;
		line-height: 112px;
		font-weight: 600;
		letter-spacing: -0.05em;
	}

	.word {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-size: 20px;
		line-height: 26px;
	}

	.right,
	.left {
		top: 0;
		left: 128px;
		width: 44px;
		height: 300px;
	}

	.top,
	.bottom {
		top: 128px;
		left: 0;
		width: 300px;
		height: 44px;
	}

	.right {
		border: 1px solid var(--accent);
		background: linear-gradient(
			180deg,
			color-mix(in oklab, var(--accent) 74%, var(--background)),
			color-mix(in oklab, var(--accent) 30%, var(--background))
		);
		transform: rotateY(90deg) translateZ(150px);
	}

	.left {
		background: var(--selected);
		transform: rotateY(-90deg) translateZ(150px);
	}

	.top {
		background: var(--border-strong);
		transform: rotateX(90deg) translateZ(150px);
	}

	.bottom {
		background: var(--surface);
		transform: rotateX(-90deg) translateZ(150px);
	}
</style>
