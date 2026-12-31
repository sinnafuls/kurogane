// What a manifest asks for, in plain words.
import type { ExtensionEvent, Grant, Manifest } from '#lib/api/extensions.js';

const grants: Record<Grant, string> = {
	storage: 'Keep data of its own',
	'server.read': 'Read a server’s name, state, address, template and capabilities',
	'console.write': 'Send commands to a server’s console',
	power: 'Start, stop, restart and kill servers',
	'players.read': 'See the names of the players who are online',
	'server.query': 'Ask a server’s game who is playing, at one of its own ports',
	'server.votifier': 'Send test votes to a server’s own ports, which may give rewards',
	banners: 'Show banners to everyone, or to those with servers on a node or of a template',
	'console.read': 'Be told of console lines that begin with certain words',
	'image.write': 'Switch a server to another image of its template',
	wipe: 'Stop a server, back it up and remove the files listed below',
	git: 'Fetch Git repositories into a server’s folders, after a backup, with keys the panel keeps',
	status: 'Set up a public page that anyone can read, showing the servers an admin chooses',
	'servers.own':
		'Make, resize and delete people’s own servers within their budgets, and for admins change budgets'
};

const events: Record<ExtensionEvent, string> = {
	'server.state': 'a server changes state',
	'server.crashed': 'a server crashes',
	'backup.finished': 'a backup finishes'
};

/** A grant this version does not know is shown by its name. */
export const grantWords = (grant: string) =>
	Object.hasOwn(grants, grant) ? grants[grant as Grant] : grant;

export const eventWords = (manifest: Manifest) =>
	(manifest.events ?? []).map((event) =>
		Object.hasOwn(events, event) ? events[event] : String(event)
	);
