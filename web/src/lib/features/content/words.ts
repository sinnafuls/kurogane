import type { Loader, Source } from '#lib/api/content.js';
import type { Server } from '#lib/api/panel.js';
import { openChange } from '#lib/features/changes/state.svelte.js';

export const sourceNames: Record<Source, string> = {
	modrinth: 'Modrinth',
	curseforge: 'CurseForge',
	ftb: 'FTB',
	hangar: 'Hangar',
	umod: 'uMod'
};

export const loaderNames: Record<Loader, string> = {
	paper: 'Paper',
	purpur: 'Purpur',
	fabric: 'Fabric',
	quilt: 'Quilt',
	forge: 'Forge',
	neoforge: 'NeoForge'
};

/** A link from a source, which is followed only where it is an https address. */
export const secure = (url: string | null) => (url && /^https:\/\//i.test(url) ? url : undefined);

/** Why nothing can be installed or changed just now, or nothing. */
export function blockedWhy(server: Server): string {
	if (!server.permissions.includes('mods.install')) {
		return 'Your access to this server does not include installing. Its owner can give it.';
	}
	if (openChange(server.id)) {
		return 'A change is under way. The next one can begin when it is over.';
	}
	if (server.status.state === 'unknown') return 'The node is offline.';
	if (server.status.state === 'installing' || server.status.state === 'created') {
		return 'The server is being installed.';
	}
	return '';
}

/** A member who may install and is still refused has had it turned off by an admin. */
export const turnedOff = 'An admin has turned installing off for members.';
