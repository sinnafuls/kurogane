import type { Permission } from '#lib/api/panel.js';

interface Group {
	label: string;
	permissions: { name: Permission; label: string }[];
}

/** Every permission of the API, in the order and the groups they are shown in. */
export const groups: Group[] = [
	{
		label: 'Console',
		permissions: [
			{ name: 'console.read', label: 'See live output' },
			{ name: 'console.write', label: 'Send commands' }
		]
	},
	{
		label: 'Power',
		permissions: [
			{ name: 'power.start', label: 'Start the server' },
			{ name: 'power.stop', label: 'Stop the server' },
			{ name: 'power.restart', label: 'Restart the server' },
			{ name: 'power.kill', label: 'Force kill' }
		]
	},
	{
		label: 'Files',
		permissions: [
			{ name: 'files.read', label: 'Browse and download' },
			{ name: 'files.write', label: 'Edit, upload and delete' },
			{ name: 'files.sftp', label: 'Connect over SFTP' }
		]
	},
	{
		label: 'Startup',
		permissions: [
			{ name: 'startup.read', label: 'See startup settings' },
			{ name: 'startup.write', label: 'Change startup variables' },
			{ name: 'startup.command', label: 'Change the startup command' }
		]
	},
	{
		label: 'Server',
		permissions: [
			{ name: 'members.manage', label: 'Manage members' },
			{ name: 'activity.read', label: 'See the activity' },
			{ name: 'server.reinstall', label: 'Reinstall the server' },
			{ name: 'server.delete', label: 'Delete the server' }
		]
	}
];

export const ALL: Permission[] = groups.flatMap((group) => group.permissions.map((p) => p.name));

/** What a member can be given. Deleting a server is never one of them. */
export const FOR_MEMBERS: Permission[] = ALL.filter((name) => name !== 'server.delete');

const labels = new Map(groups.flatMap((group) => group.permissions.map((p) => [p.name, p.label])));

/** A permission in words. One this version does not know is shown by its name. */
export function permissionLabel(name: string): string {
	return labels.get(name as Permission) ?? name;
}

/** The same list in the order of `ALL`, without repeats. */
export function ordered(permissions: Iterable<Permission>): Permission[] {
	const wanted = new Set(permissions);
	return ALL.filter((name) => wanted.has(name));
}

/** "Read only", or how many there are. */
export function permissionSummary(permissions: Permission[]): string {
	if (permissions.length === 0) return 'No permissions';
	if (permissions.every((name) => name.endsWith('.read'))) return 'Read only';
	return permissions.length === 1 ? '1 permission' : `${permissions.length} permissions`;
}

export const COMMAND_WARNING =
	'Whoever has this can change the command the server starts with, and so run any program inside its container.';
