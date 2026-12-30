import type { SoftwareKind } from '#lib/api/changes.js';

export const kindNames: Record<SoftwareKind, string> = {
	paper: 'Paper',
	purpur: 'Purpur',
	fabric: 'Fabric',
	quilt: 'Quilt',
	forge: 'Forge',
	neoforge: 'NeoForge',
	vanilla: 'Vanilla'
};

/** Whether a Minecraft version such as `1.20.4` is older than another. */
export function older(version: string, than: string): boolean {
	const parts = (text: string) => text.split('.').map(Number);
	const [left, right] = [parts(version), parts(than)];
	for (let at = 0; at < Math.max(left.length, right.length); at++) {
		const difference = (left[at] ?? 0) - (right[at] ?? 0);
		if (difference !== 0) return difference < 0;
	}
	return false;
}
