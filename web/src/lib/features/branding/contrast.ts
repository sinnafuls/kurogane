// The contrast of an accent, as the panel works it out before it accepts one.

/** Every background the accent is used on: the panel's list, which its tests compare. */
export const ACCENT_BACKGROUNDS = [
	'background',
	'sidebar',
	'well',
	'surface',
	'raised',
	'selected'
];

export const MIN_CONTRAST = 4.5;

/** The parts of `#rrggbb`, or of the `#rgb` that a stylesheet may be shortened to. */
function parts(colour: string): number[] | undefined {
	const hex = colour.trim().toLowerCase();
	if (/^#[0-9a-f]{3}$/.test(hex)) return [...hex.slice(1)].map((digit) => parseInt(digit, 16) * 17);
	if (!/^#[0-9a-f]{6}$/.test(hex)) return undefined;
	return [1, 3, 5].map((at) => parseInt(hex.slice(at, at + 2), 16));
}

function luminance([red, green, blue]: number[]): number {
	const linear = (part: number) => {
		const share = part / 255;
		return share <= 0.04045 ? share / 12.92 : ((share + 0.055) / 1.055) ** 2.4;
	};
	return 0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue);
}

export interface Worst {
	/** Cut to two places, so that a colour just short never reads as enough. */
	ratio: number;
	background: string;
}

/** The background a colour is read worst on, or nothing if it is not a colour. */
export function worstContrast(
	colour: string,
	backgrounds: Record<string, string>
): Worst | undefined {
	const chosen = parts(colour);
	if (!chosen) return undefined;
	const one = luminance(chosen);
	let worst: Worst | undefined;
	for (const [background, value] of Object.entries(backgrounds)) {
		const under = parts(value);
		if (!under) continue;
		const other = luminance(under);
		const ratio = (Math.max(one, other) + 0.05) / (Math.min(one, other) + 0.05);
		if (!worst || ratio < worst.ratio) worst = { ratio, background };
	}
	return worst && { ...worst, ratio: Math.floor(worst.ratio * 100) / 100 };
}
