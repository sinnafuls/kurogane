import ArchiveIcon from '@lucide/svelte/icons/archive';
import ClockIcon from '@lucide/svelte/icons/clock';
import DatabaseIcon from '@lucide/svelte/icons/database';
import FileIcon from '@lucide/svelte/icons/file';
import GlobeIcon from '@lucide/svelte/icons/globe';
import KeyRoundIcon from '@lucide/svelte/icons/key-round';
import ListIcon from '@lucide/svelte/icons/list';
import NetworkIcon from '@lucide/svelte/icons/network';
import PlayIcon from '@lucide/svelte/icons/play';
import PlugIcon from '@lucide/svelte/icons/plug';
import SlidersHorizontalIcon from '@lucide/svelte/icons/sliders-horizontal';
import TerminalIcon from '@lucide/svelte/icons/terminal';
import TriangleAlertIcon from '@lucide/svelte/icons/triangle-exclamation-point';
import UsersIcon from '@lucide/svelte/icons/users';
import type { NavGroup } from '#lib/components/app/app-shell.js';

export type ServerPage =
	| 'console'
	| 'files'
	| 'plugins'
	| 'players'
	| 'worlds'
	| 'config'
	| 'crashes'
	| 'backups'
	| 'schedules'
	| 'databases'
	| 'network'
	| 'startup'
	| 'members'
	| 'activity';

/** The server menu: the sidebar on wide screens and the row of links on phones. */
export function serverNav(href: (page: ServerPage) => string, current: ServerPage): NavGroup[] {
	const item = (page: ServerPage, label: string, icon: NavGroup['items'][number]['icon']) => ({
		label,
		href: href(page),
		icon,
		current: page === current
	});
	return [
		{
			label: 'Manage',
			items: [
				item('console', 'Console', TerminalIcon),
				item('files', 'Files', FileIcon),
				item('plugins', 'Plugins', PlugIcon),
				item('players', 'Players', UsersIcon),
				item('worlds', 'Worlds', GlobeIcon),
				item('config', 'Config', SlidersHorizontalIcon),
				item('crashes', 'Crashes', TriangleAlertIcon)
			]
		},
		{
			label: 'Data',
			items: [
				item('backups', 'Backups', ArchiveIcon),
				item('schedules', 'Schedules', ClockIcon),
				item('databases', 'Databases', DatabaseIcon)
			]
		},
		{
			label: 'Settings',
			items: [
				item('network', 'Network', NetworkIcon),
				item('startup', 'Startup', PlayIcon),
				item('members', 'Members', KeyRoundIcon),
				item('activity', 'Activity', ListIcon)
			]
		}
	];
}
