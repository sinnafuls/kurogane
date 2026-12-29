import type { User } from '#lib/api/client.js';
import type { Server } from '#lib/api/panel.js';
import { undrawn } from '#lib/features/undrawn.js';

/**
 * Whether the server menu offers "Leave server": to a member, so not to the owner, and not to
 * an admin, who sees every server without being on it.
 */
export function mayLeave(user: User, server: Pick<Server, 'owner_id'> | undefined): boolean {
	return undrawn && server !== undefined && !user.is_admin && server.owner_id !== user.id;
}
