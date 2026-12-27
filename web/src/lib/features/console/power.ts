import { toast } from 'svelte-sonner';
import type { ServerState } from '#lib/types/server.js';
import type { PowerAction } from './types.js';

const allowed: Record<ServerState, PowerAction[]> = {
	installing: [],
	install_failed: [],
	offline: ['start'],
	asleep: ['start'],
	starting: ['restart', 'stop', 'kill'],
	running: ['restart', 'stop', 'kill'],
	stopping: ['kill'],
	crashed: ['start'],
	unknown: []
};

/** The transitions the lifecycle accepts from this state. */
export function canPower(state: ServerState, action: PowerAction): boolean {
	return allowed[state].includes(action);
}

/** Whether the server has a process that takes commands. */
export function takesCommands(state: ServerState): boolean {
	return state === 'running' || state === 'starting';
}

export async function copyAddress(address: string): Promise<void> {
	try {
		await navigator.clipboard.writeText(address);
		toast('Address copied');
	} catch {
		toast.error('Could not copy the address');
	}
}
