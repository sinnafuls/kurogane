import { resolve } from '$app/paths';
import ArchiveIcon from '@lucide/svelte/icons/archive';
import ChartLineIcon from '@lucide/svelte/icons/chart-line';
import ClockIcon from '@lucide/svelte/icons/clock';
import DatabaseIcon from '@lucide/svelte/icons/database';
import FileIcon from '@lucide/svelte/icons/file';
import FolderSyncIcon from '@lucide/svelte/icons/folder-sync';
import GlobeIcon from '@lucide/svelte/icons/globe';
import KeyRoundIcon from '@lucide/svelte/icons/key-round';
import ListIcon from '@lucide/svelte/icons/list';
import NetworkIcon from '@lucide/svelte/icons/network';
import PackageIcon from '@lucide/svelte/icons/package';
import PlayIcon from '@lucide/svelte/icons/play';
import PlugIcon from '@lucide/svelte/icons/plug';
import PuzzleIcon from '@lucide/svelte/icons/puzzle';
import ScrollTextIcon from '@lucide/svelte/icons/scroll-text';
import SettingsIcon from '@lucide/svelte/icons/settings';
import SlidersHorizontalIcon from '@lucide/svelte/icons/sliders-horizontal';
import TerminalIcon from '@lucide/svelte/icons/terminal';
import TriangleAlertIcon from '@lucide/svelte/icons/triangle-exclamation-point';
import UsersIcon from '@lucide/svelte/icons/users';
import type { Permission } from '#lib/api/panel.js';
import type { NavGroup, NavItem } from '#lib/components/app/app-shell.js';

const pages = {
	console: { label: 'Console', icon: TerminalIcon },
	usage: { label: 'Usage', icon: ChartLineIcon },
	files: { label: 'Files', icon: FileIcon },
	sftp: { label: 'SFTP', icon: FolderSyncIcon },
	plugins: { label: 'Plugins', icon: PlugIcon },
	mods: { label: 'Mods', icon: PlugIcon },
	players: { label: 'Players', icon: UsersIcon },
	worlds: { label: 'Worlds', icon: GlobeIcon },
	config: { label: 'Config', icon: SlidersHorizontalIcon },
	crashes: { label: 'Crashes', icon: TriangleAlertIcon },
	logs: { label: 'Logs', icon: ScrollTextIcon },
	backups: { label: 'Backups', icon: ArchiveIcon },
	schedules: { label: 'Schedules', icon: ClockIcon },
	databases: { label: 'Databases', icon: DatabaseIcon },
	network: { label: 'Network', icon: NetworkIcon },
	software: { label: 'Software', icon: PackageIcon },
	startup: { label: 'Startup', icon: PlayIcon },
	members: { label: 'Members', icon: KeyRoundIcon },
	activity: { label: 'Activity', icon: ListIcon },
	settings: { label: 'Settings', icon: SettingsIcon },
	// Never listed by itself: each extension with a page is an item of its own.
	extension: { label: 'Extension', icon: PuzzleIcon }
} satisfies Record<string, Pick<NavItem, 'label' | 'icon'>>;

export type ServerPage = keyof typeof pages;

const groups: { label: string; pages: ServerPage[] }[] = [
	{
		label: 'Manage',
		pages: [
			'console',
			'usage',
			'files',
			'sftp',
			'plugins',
			'mods',
			'players',
			'worlds',
			'config',
			'crashes',
			'logs'
		]
	},
	{ label: 'Data', pages: ['backups', 'schedules', 'databases'] },
	{
		label: 'Settings',
		pages: ['network', 'software', 'startup', 'members', 'activity', 'settings']
	}
];

/** The links a phone shows before any scrolling. The others follow in the sidebar's order. */
const firstTabs: ServerPage[] = ['console', 'files', 'sftp', 'backups', 'schedules', 'members'];

export type PageHref = (page: ServerPage) => string;

/**
 * The server pages that exist in the app, for someone with these permissions. The page being
 * shown is listed while they are not known yet.
 */
export function livePages(
	current: ServerPage,
	permissions?: Permission[],
	capabilities?: string[]
): ServerPage[] {
	const may = (page: ServerPage, permission: Permission) =>
		permissions ? permissions.includes(permission) : page === current;
	// The tools that read what a Minecraft server keeps in its files.
	const game = (page: ServerPage) =>
		(capabilities ? capabilities.includes('minecraft-java') : page === current) &&
		may(page, 'files.read');
	// Mods or plugins, named after what the server takes. A Minecraft server that takes
	// neither has the page too, for what it says and for the modpacks.
	const takes = (capability: string) => capabilities?.includes(capability) ?? false;
	const content: ServerPage | undefined = !capabilities
		? current === 'mods'
			? 'mods'
			: undefined
		: takes('plugins') || takes('rust')
			? 'plugins'
			: takes('mods') || takes('palworld') || takes('minecraft-java')
				? 'mods'
				: undefined;
	return [
		'console',
		...(may('usage', 'console.read') ? ['usage' as const] : []),
		...(may('files', 'files.read') ? ['files' as const] : []),
		...(may('sftp', 'files.sftp') ? ['sftp' as const] : []),
		...(content && may(content, 'files.read') ? [content] : []),
		...(game('players') ? ['players' as const] : []),
		...(game('worlds') ? ['worlds' as const] : []),
		...(may('config', 'files.read') ? ['config' as const] : []),
		...(game('crashes') ? ['crashes' as const] : []),
		...(may('logs', 'files.read') ? ['logs' as const] : []),
		...(may('backups', 'backups.read') ? ['backups' as const] : []),
		...(may('schedules', 'schedules.read') ? ['schedules' as const] : []),
		...(may('databases', 'databases.read') ? ['databases' as const] : []),
		...(may('network', 'network.read') ? ['network' as const] : []),
		...(may('startup', 'startup.read') ? ['startup' as const] : []),
		...(may('members', 'members.manage') ? ['members' as const] : []),
		...(may('activity', 'activity.read') ? ['activity' as const] : []),
		...(may('settings', 'server.rename') ||
		may('settings', 'server.reinstall') ||
		may('settings', 'server.delete') ||
		may('settings', 'network.write') ||
		may('settings', 'backups.restore')
			? ['settings' as const]
			: [])
	];
}

/** The addresses of the pages that `livePages` names. */
export function livePageHref(id: string): PageHref {
	return (page) => {
		if (page === 'usage') return resolve('/(app)/servers/[id]/usage', { id });
		if (page === 'files') return resolve('/(app)/servers/[id]/files', { id });
		if (page === 'sftp') return resolve('/(app)/servers/[id]/sftp', { id });
		if (page === 'mods' || page === 'plugins') return resolve('/(app)/servers/[id]/mods', { id });
		if (page === 'players') return resolve('/(app)/servers/[id]/players', { id });
		if (page === 'worlds') return resolve('/(app)/servers/[id]/worlds', { id });
		if (page === 'config') return resolve('/(app)/servers/[id]/config', { id });
		if (page === 'crashes') return resolve('/(app)/servers/[id]/crashes', { id });
		if (page === 'logs') return resolve('/(app)/servers/[id]/logs', { id });
		if (page === 'backups') return resolve('/(app)/servers/[id]/backups', { id });
		if (page === 'schedules') return resolve('/(app)/servers/[id]/schedules', { id });
		if (page === 'databases') return resolve('/(app)/servers/[id]/databases', { id });
		if (page === 'network') return resolve('/(app)/servers/[id]/network', { id });
		if (page === 'software') return resolve('/(app)/servers/[id]/software', { id });
		if (page === 'settings') return resolve('/(app)/servers/[id]/settings', { id });
		if (page === 'startup') return resolve('/(app)/servers/[id]/startup', { id });
		if (page === 'members') return resolve('/(app)/servers/[id]/members', { id });
		if (page === 'activity') return resolve('/(app)/servers/[id]/activity', { id });
		return resolve('/(app)/servers/[id]', { id });
	};
}

/** The address of the signed-in person's account page, for the user menu of a server page. */
export const liveAccountHref = () => resolve('/(app)/account');

function item(page: ServerPage, href: PageHref, current: ServerPage): NavItem {
	// The routes of mods know the page as `mods`, whatever the server calls it.
	const shown = page === current || (page === 'plugins' && current === 'mods');
	return { ...pages[page], href: href(page), current: shown };
}

/** Pages that a menu without `only` leaves out: only some servers have them. */
const some: ServerPage[] = ['software', 'mods'];

/** The menu items of the pages that extensions add to a server. */
export function extensionItems(
	id: string,
	tabs: { extension: string; title: string }[],
	current?: string
): NavItem[] {
	return tabs.map(({ extension, title }) => ({
		label: title,
		icon: PuzzleIcon,
		href: resolve('/(app)/servers/[id]/extensions/[extension]', { id, extension }),
		current: extension === current
	}));
}

/** The server menu as the sidebar of wide screens shows it. `only` names the pages that exist. */
export function serverNav(
	href: PageHref,
	current: ServerPage,
	only?: ServerPage[],
	extensions: NavItem[] = []
): NavGroup[] {
	return groups
		.map((group) => ({
			label: group.label,
			items: group.pages
				.filter((page) => only?.includes(page) ?? !some.includes(page))
				.map((page) => item(page, href, current))
		}))
		.concat({ label: 'Extensions', items: extensions })
		.filter((group) => group.items.length > 0);
}

/** The server menu as the row of links on phones. `only` names the pages that exist. */
export function serverTabs(
	href: PageHref,
	current: ServerPage,
	only?: ServerPage[],
	extensions: NavItem[] = []
): NavItem[] {
	const rest = groups.flatMap((group) => group.pages).filter((page) => !firstTabs.includes(page));
	return [...firstTabs, ...rest]
		.filter((page) => only?.includes(page) ?? !some.includes(page))
		.map((page) => item(page, href, current))
		.concat(extensions);
}
