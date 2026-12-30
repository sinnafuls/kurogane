import { bytesLimit } from '#lib/features/console/units.js';
import type { Node } from '#lib/api/panel.js';

/** How long ago the panel last heard from a node. */
export function lastSeen(node: Node, at: number): string {
	if (!node.last_seen_at) return 'Never';
	const seconds = Math.max(0, Math.floor((at - Date.parse(node.last_seen_at)) / 1000));
	if (seconds < 60) return `${seconds} s ago`;
	if (seconds < 3600) return `${Math.floor(seconds / 60)} min ago`;
	if (seconds < 172_800) return `${Math.floor(seconds / 3600)} h ago`;
	return `${Math.floor(seconds / 86_400)} d ago`;
}

export const size = (bytes: number) => (bytes > 0 ? bytesLimit(bytes) : '0 GB');
