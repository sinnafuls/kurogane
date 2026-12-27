import type { Allocation } from '#lib/api/panel.js';

/** A run of neighbouring ports on one address. */
export interface PortRange {
	ip: string;
	from: number;
	to: number;
	/** How many of its ports a server uses. */
	used: number;
}

/** Whether each port of each address is taken, whatever the protocol. */
function byAddress(allocations: Allocation[]): Map<string, Map<number, boolean>> {
	const addresses = new Map<string, Map<number, boolean>>();
	for (const allocation of allocations) {
		let ports = addresses.get(allocation.ip);
		if (!ports) addresses.set(allocation.ip, (ports = new Map()));
		// A port is free only when neither its TCP nor its UDP side has a server.
		ports.set(
			allocation.port,
			(ports.get(allocation.port) ?? false) || allocation.server_id !== null
		);
	}
	return addresses;
}

/** The ports of a node as ranges, by address and then by port. */
export function portRanges(allocations: Allocation[]): PortRange[] {
	const ranges: PortRange[] = [];
	const addresses = [...byAddress(allocations)].sort(([a], [b]) => a.localeCompare(b));
	for (const [ip, ports] of addresses) {
		let current: PortRange | undefined;
		for (const port of [...ports.keys()].sort((a, b) => a - b)) {
			if (current && port === current.to + 1) current.to = port;
			else ranges.push((current = { ip, from: port, to: port, used: 0 }));
			if (ports.get(port)) current.used += 1;
		}
	}
	return ranges;
}

/** The ports no server uses, lowest first. */
export function freePorts(allocations: Allocation[]): number[] {
	const free = new Set<number>();
	for (const ports of byAddress(allocations).values()) {
		for (const [port, taken] of ports) if (!taken) free.add(port);
	}
	return [...free].sort((a, b) => a - b);
}

export function rangeText(range: Pick<PortRange, 'from' | 'to'>): string {
	return range.from === range.to ? String(range.from) : `${range.from}–${range.to}`;
}

const MAX_PORTS = 1000;

/** What is wrong with a port or a range as typed, or the text to send. */
export function parsePorts(text: string): { ports: string } | { error: string } {
	const match = /^(\d{1,5})(?:\s*-\s*(\d{1,5}))?$/.exec(text.trim());
	if (!match) return { error: 'Enter one port, or a range such as 25565-25570.' };
	const from = Number(match[1]);
	const to = Number(match[2] ?? match[1]);
	if (from < 1 || to > 65535) return { error: 'Use ports from 1 to 65535.' };
	if (from > to) return { error: 'Put the lower port first.' };
	if (to - from + 1 > MAX_PORTS) return { error: `Add at most ${MAX_PORTS} ports at a time.` };
	return { ports: from === to ? String(from) : `${from}-${to}` };
}
