import { branding } from '#lib/branding.svelte.js';

/** Pixels of texture per CSS pixel of the 300 px tile face. */
const SCALE = 2;
const SIZE = 300 * SCALE;

/**
 * Draws the tile's face, as `iron-tile-static.svelte` lays it out, for use as a texture.
 * Colours and fonts are read from the design tokens on `element`.
 */
export async function drawTileFace(element: Element): Promise<HTMLCanvasElement> {
	const style = getComputedStyle(element);
	const token = (name: string) => style.getPropertyValue(name).trim();
	const mono = token('--font-mono');
	const sans = token('--font-sans');

	const fonts = {
		number: `${24 * SCALE}px ${mono}`,
		symbol: `600 ${124 * SCALE}px ${mono}`,
		word: `${20 * SCALE}px ${sans}`
	};
	const text = { number: '26', symbol: 'Fe', word: branding.name };
	// The page already uses both families; this only waits for them. Naming the text keeps
	// the browser from fetching the subsets for scripts the tile does not use.
	await Promise.allSettled(
		(['number', 'symbol', 'word'] as const).map((part) =>
			document.fonts.load(fonts[part], text[part])
		)
	);

	const canvas = document.createElement('canvas');
	canvas.width = SIZE;
	canvas.height = SIZE;
	const context = canvas.getContext('2d');
	if (!context) throw new Error('2D canvas is not available');

	// The 140 degree gradient of the still tile.
	const angle = (140 * Math.PI) / 180;
	const [dx, dy] = [Math.sin(angle), -Math.cos(angle)];
	const half = (SIZE * (Math.abs(dx) + Math.abs(dy))) / 2;
	const centre = SIZE / 2;
	const gradient = context.createLinearGradient(
		centre - dx * half,
		centre - dy * half,
		centre + dx * half,
		centre + dy * half
	);
	gradient.addColorStop(0, token('--border-strong'));
	gradient.addColorStop(0.45, token('--selected'));
	gradient.addColorStop(1, token('--surface'));
	context.fillStyle = gradient;
	context.fillRect(0, 0, SIZE, SIZE);

	// Hairlines, for the look of worked metal.
	context.globalAlpha = 0.022;
	context.fillStyle = token('--text');
	for (let x = 0; x < SIZE; x += 3 * SCALE) context.fillRect(x, 0, SCALE, SIZE);
	context.globalAlpha = 1;

	const border = 1.5 * SCALE;
	context.strokeStyle = token('--accent');
	context.lineWidth = border;
	context.strokeRect(border / 2, border / 2, SIZE - border, SIZE - border);

	const left = 24 * SCALE;
	context.textBaseline = 'middle';

	context.font = fonts.number;
	context.fillStyle = token('--text-secondary');
	context.fillText(text.number, left, 38 * SCALE);

	context.fillStyle = token('--text');
	context.font = fonts.symbol;
	context.letterSpacing = `${-0.05 * 124 * SCALE}px`;
	context.fillText(text.symbol, left, 190 * SCALE);
	context.letterSpacing = '0px';

	context.font = fonts.word;
	context.fillText(text.word, left, 264 * SCALE, SIZE - 2 * left);

	return canvas;
}
