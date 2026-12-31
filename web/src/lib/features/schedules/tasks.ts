// What a task needs: whoever saves or runs a schedule must be able to do it by hand.
import type { ScheduleTask } from '#lib/api/data.js';
import type { Permission } from '#lib/api/panel.js';
import { permissionLabel } from '#lib/features/permissions/permissions.js';

export const POWER: { value: string; label: string }[] = [
	{ value: 'start', label: 'Start server' },
	{ value: 'stop', label: 'Stop server' },
	{ value: 'restart', label: 'Restart server' },
	{ value: 'kill', label: 'Kill server' }
];

function needed(task: Pick<ScheduleTask, 'kind' | 'value'>): Permission | undefined {
	// What an extension's grants need is known to the panel, which says so when it refuses.
	if (task.kind === 'extension') return undefined;
	// A webhook does nothing to the server.
	if (task.kind === 'webhook') return undefined;
	if (task.kind === 'command') return 'console.write';
	if (task.kind === 'backup') return 'backups.create';
	return `power.${task.value}` as Permission;
}

/** The permission the person lacks for this task, if one. */
export function missing(
	task: Pick<ScheduleTask, 'kind' | 'value'>,
	permissions: Permission[]
): Permission | undefined {
	const permission = needed(task);
	return !permission || permissions.includes(permission) ? undefined : permission;
}

export const reason = (permission: Permission) =>
	`You may not “${permissionLabel(permission)}” on this server.`;
