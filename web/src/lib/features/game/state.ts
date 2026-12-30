// What the state of a server allows its game tools to do.
import type { Server } from '#lib/api/panel.js';

/** Stopped, so that the panel may change its files. */
export const isOff = (server: Server) =>
	['created', 'install_failed', 'offline', 'crashed'].includes(server.status.state);

/** Why files cannot be changed while the server is off, or nothing. */
export function needsOff(server: Server): string | undefined {
	if (isOff(server)) return undefined;
	return server.status.state === 'unknown' ? 'The node is offline.' : 'Stop the server first.';
}
