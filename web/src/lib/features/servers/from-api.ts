// Turns the panel's answers into what the server list and the server pages show.
import type {
	Node,
	Permission,
	PowerAction,
	Server,
	ServerState as ApiServerState,
	ServerStatus
} from '#lib/api/panel.js';
import type { ServerState } from '#lib/types/server.js';
import type { FleetUsage, ServerSummary } from './types.js';

/**
 * The state as the interface names it. A server made a moment ago is about to install, and one
 * that sleeps is offline to the panel.
 */
export function shownState(state: ApiServerState, asleep = false): ServerState {
	if (asleep && state === 'offline') return 'asleep';
	return state === 'created' ? 'installing' : state;
}

/** Whether a server in this state has a container, and so readings. */
export function hasReadings(state: ApiServerState): boolean {
	return state === 'starting' || state === 'running' || state === 'stopping';
}

const PROBLEM_LIMIT = 160;

/** Text from a node, made safe to sit in one line of the interface. */
export function oneLine(text: string): string {
	const plain = text
		// Terminal escape sequences whole, so that no "[31m" is left behind.
		// eslint-disable-next-line no-control-regex
		.replace(/\u001b(?:\[[0-?]*[ -/]*[@-~]|\][^\u0007\u001b]*(?:\u0007|\u001b\\)?|[@-Z\\^_])/g, '')
		// eslint-disable-next-line no-control-regex
		.replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029]+/g, ' ')
		.replace(/ {2,}/g, ' ')
		.trim();
	return plain.length > PROBLEM_LIMIT ? `${plain.slice(0, PROBLEM_LIMIT - 1)}…` : plain;
}

/** Why the server needs attention, in a few words. */
export function problemText(status: ServerStatus): string | undefined {
	if (status.state === 'crashed') {
		if (status.out_of_memory) return 'Out of memory';
		if (status.problem) return oneLine(status.problem) || undefined;
		// The node calls that a crash only when there is a report.
		if (status.exit_code === 0) return 'Wrote a crash report';
		return status.exit_code === null ? undefined : `Exit code ${status.exit_code}`;
	}
	if (status.state === 'install_failed' && status.problem) {
		return oneLine(status.problem) || undefined;
	}
	return undefined;
}

const powerPermission: Record<PowerAction, Permission> = {
	start: 'power.start',
	stop: 'power.stop',
	restart: 'power.restart',
	kill: 'power.kill'
};

/** The power actions the caller may use on this server, whatever its state. */
export function allowedPower(server: Server): PowerAction[] {
	const actions = Object.keys(powerPermission) as PowerAction[];
	return actions.filter((action) => server.permissions.includes(powerPermission[action]));
}

export function summarise(server: Server, cpuHistory: (number | null)[]): ServerSummary {
	const stats = hasReadings(server.status.state) ? server.stats : null;
	return {
		id: server.id,
		name: server.name,
		template: server.template.name,
		symbol: server.template.symbol,
		state: shownState(server.status.state, server.status.asleep),
		problem: problemText(server.status),
		address: server.address,
		node: server.node.name,
		cpuPercent: stats?.cpu_percent ?? null,
		cpuLimitPercent: server.limits.cpu_percent,
		cpuHistory,
		memoryBytes: stats?.memory_bytes ?? null,
		memoryLimitBytes: server.limits.memory_bytes,
		tags: server.tags,
		suspended: server.suspended,
		allowed: allowedPower(server),
		mayCommand: server.permissions.includes('console.write')
	};
}

/** Totals across the nodes. Capacity counts only the nodes that have reported what they have. */
export function fleetUsage(nodes: Node[]): FleetUsage {
	const fleet: FleetUsage = {
		nodes: nodes.length,
		cpuCoresUsed: 0,
		cpuCores: 0,
		memoryUsedBytes: 0,
		memoryBytes: 0
	};
	for (const node of nodes) {
		if (!node.system) continue;
		fleet.cpuCores += node.system.cpu_cores;
		fleet.memoryBytes += node.system.memory_bytes;
		if (node.state !== 'online' || !node.usage) continue;
		fleet.cpuCoresUsed += node.usage.cpu_percent / 100;
		fleet.memoryUsedBytes += node.usage.memory_bytes;
	}
	return fleet;
}
