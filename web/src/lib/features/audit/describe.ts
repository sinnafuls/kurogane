// What an audit entry says in words. Names, paths and commands in an entry were written by
// people, so they are kept apart from the words around them and shown as untrusted text.
import { branding } from '#lib/branding.svelte.js';
import type { AuditEntry, TargetKind } from '#lib/api/accounts.js';
import { permissionLabel } from '#lib/features/permissions/permissions.js';

export interface Part {
	text: string;
	/** Written by someone outside this code: a name, a path, a command. */
	untrusted?: boolean;
}

export interface Described {
	/** The whole sentence, naming what it was done to. For the log of the whole panel. */
	title: Part[];
	/** The same without the server, for a server's own activity. */
	short: string;
	/** What else is known, or nothing. */
	detail: Part[];
}

const say = (text: string): Part => ({ text });
const quote = (text: string): Part => ({ text, untrusted: true });

const text = (value: unknown) => (typeof value === 'string' && value ? value : undefined);
const number = (value: unknown) =>
	typeof value === 'number' && Number.isFinite(value) ? value : undefined;
const list = (value: unknown): string[] =>
	Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];

const unnamed: Record<TargetKind, string> = {
	user: 'a user',
	invite: 'an invite',
	api_key: 'an API key',
	server: 'a server',
	node: 'a node',
	template: 'a template',
	settings: 'the settings',
	backup_storage: 'a backup storage',
	database_host: 'a database host',
	mount: 'a mount',
	ssh_key: 'an SSH key',
	dns_credential: 'a Cloudflare token',
	shared_domain: 'a shared domain',
	notification_target: 'a notification',
	extension: 'an extension',
	integration: 'a mod source',
	private_network: 'a private network'
};

const playerActions: Record<string, string> = {
	'player.kick': 'Kicked a player',
	'player.ban': 'Banned a player',
	'player.unban': 'Unbanned a player',
	'player.op': 'Made a player an operator',
	'player.deop': 'Removed an operator',
	'player.whitelist': 'Added a player to the whitelist',
	'player.unwhitelist': 'Removed a player from the whitelist',
	'player.message': 'Messaged a player',
	'player.teleport': 'Teleported a player'
};

/** A list in words, cut after a few. */
function some(items: string[], total = items.length, shown = 3): Part[] {
	const parts: Part[] = [];
	items.slice(0, shown).forEach((item, index) => {
		if (index > 0) parts.push(say(', '));
		parts.push(quote(item));
	});
	const rest = total - Math.min(items.length, shown);
	if (rest > 0) parts.push(say(parts.length > 0 ? ` and ${rest} more` : `${rest} in all`));
	return parts;
}

const labels = (permissions: string[]) => permissions.map(permissionLabel).join(', ');

type Words = { short: string; title?: Part[]; detail?: Part[] };

/** What a schedule did says which one. */
function words(entry: AuditEntry): Words | undefined {
	const said = action(entry);
	if (!said) return said;
	const detail = [...(said.detail ?? [])];
	// And what was done through an extension says which one.
	for (const [label, value] of [
		['Extension', text(entry.details.extension)],
		['Schedule', text(entry.details.schedule)]
	] as const) {
		if (value) detail.push(say(`${detail.length > 0 ? '. ' : ''}${label}: `), quote(value));
	}
	return { ...said, detail };
}

function action(entry: AuditEntry): Words | undefined {
	const { details } = entry;
	const target = entry.target?.name
		? quote(entry.target.name)
		: say(entry.target ? unnamed[entry.target.kind] : 'something');
	const on = (short: string, ...rest: Part[]): Words => ({
		short,
		title: [say(`${short} `), ...rest]
	});

	// What was done to a backup, schedule or database of a server: the entry's target is the
	// server, and `details.name` the thing.
	const thing = (verb: string, one: string, kind: string, ...facts: Part[]): Words => {
		const name = text(details.name);
		return {
			short: `${verb} ${one}`,
			title: name
				? [
						say(`${verb} ${kind} `),
						quote(name),
						...(entry.target?.name ? [say(' on '), target] : [])
					]
				: undefined,
			detail: [...(name ? [quote(name)] : []), ...facts]
		};
	};
	/** Changes in a sentence: only the keys that are there were changed. */
	const changes = (...facts: (string | false | undefined)[]) => {
		const said = facts.filter((fact): fact is string => !!fact).join(', ');
		return said ? [say(`. ${said}`)] : [];
	};

	const paths = list(details.paths);
	const count = number(details.count) ?? paths.length;
	const items = (verb: string, one: string): Words => ({
		short: count > 1 ? `${verb} ${count} items` : `${verb} ${one}`,
		detail: some(paths, count)
	});

	switch (entry.action) {
		case 'auth.login':
			return {
				short:
					details.recovery_code === true
						? 'Signed in with a recovery code'
						: details.two_factor === true
							? 'Signed in with two-factor'
							: 'Signed in'
			};
		case 'auth.login_failed': {
			const reason =
				details.reason === 'code'
					? 'Wrong two-factor code'
					: details.reason === 'unknown_name'
						? 'Nobody has that name'
						: details.reason === 'password'
							? 'Wrong password'
							: '';
			return {
				short: 'Failed sign-in',
				title: entry.target?.name ? [say('Failed sign-in for '), target] : [say('Failed sign-in')],
				detail: reason ? [say(reason)] : []
			};
		}
		case 'auth.logout':
			return { short: 'Signed out' };
		case 'auth.email_confirm':
			return { short: 'Confirmed their email address' };
		case 'auth.password_reset':
			return entry.target?.name
				? on('Reset the password of', target, say(' with a link'))
				: { short: 'Chose a new password with a reset link' };

		case 'api_key.create': {
			const servers = details.servers;
			const facts = [
				`${list(details.permissions).length} permissions`,
				servers === null
					? 'all servers'
					: number(servers) !== undefined
						? `${servers} ${servers === 1 ? 'server' : 'servers'}`
						: '',
				details.admin === true ? 'admin access' : ''
			].filter(Boolean);
			return { ...on('Created API key', target), detail: [say(facts.join(', '))] };
		}
		case 'api_key.revoke':
			return on('Revoked API key', target);

		case 'user.invite':
			return on('Invited', target, say(details.is_admin === true ? ' as an admin' : ''));
		case 'user.invite_withdraw':
			return on('Withdrew the invite for', target);
		case 'user.join':
			return {
				short: details.is_admin === true ? 'Joined as an admin' : 'Joined with an invite'
			};
		case 'user.update':
			return typeof details.is_admin === 'boolean'
				? on('Made', target, say(details.is_admin ? ' an admin' : ' a user'))
				: on('Changed', target);
		case 'user.delete':
			return on('Deleted user', target);
		case 'budget.set':
			return on('Set the budget of', target);
		case 'budget.remove':
			return on('Removed the budget of', target);
		case 'user.reset_link':
			return on('Made a password reset link for', target);
		case 'user.two_factor_remove':
			return on('Removed two-factor from', target);
		case 'user.sessions_end':
			return on('Signed', target, say(' out everywhere'));
		case 'user.email':
			return on('Changed the email address of', target);
		case 'account.email':
			return { short: 'Asked to change their email address' };
		case 'account.avatar':
			return { short: 'Changed their picture' };
		case 'account.avatar_remove':
			return { short: 'Removed their picture' };
		case 'account.password':
			return { short: 'Changed their password' };
		case 'account.two_factor_on':
			return { short: 'Turned on two-factor' };
		case 'account.two_factor_off':
			return { short: 'Turned off two-factor' };
		case 'account.recovery_codes':
			return { short: 'Made new recovery codes' };
		case 'account.sessions_end':
			// One session or all the others: the panel records both under this name.
			return { short: 'Signed out sessions of their own' };
		case 'settings.sign_in': {
			const facts: string[] = [];
			const required = text(details.require_two_factor);
			if (required) facts.push(`Two-factor required for ${required}`);
			const days = number(details.invite_days);
			if (days) facts.push(`invite links last ${days === 1 ? '1 day' : `${days} days`}`);
			return { short: 'Changed the sign-in rules', detail: [say(facts.join(', '))] };
		}
		case 'node.create':
			return on('Added node', target);
		case 'node.update': {
			// Which settings, and not their values: an address here would escape privacy mode.
			const changed = Object.entries({
				name: 'name',
				public_address: 'public address',
				public_ip: 'IP shown for servers',
				memory_limit_bytes: 'memory limit',
				disk_limit_bytes: 'disk limit'
			}).flatMap(([key, label]) => (key in details ? [label] : []));
			return { ...on('Changed node', target), detail: [say(changed.join(', '))] };
		}
		case 'node.delete':
			return on('Deleted node', target);
		case 'node.enroll':
			return on('Enrolled node', target);
		case 'node.revoke':
			return on('Revoked node', target);
		case 'node.allocations': {
			const ip = text(details.ip);
			const ports = text(details.ports) ?? number(details.ports)?.toString();
			return {
				...on('Changed the allocations of', target),
				detail: ip ? [quote(ip), ...(ports ? [say(', ports '), quote(ports)] : [])] : []
			};
		}
		case 'template.create':
			return on('Added template', target);
		case 'template.update':
			return on('Changed template', target);
		case 'template.delete':
			return on('Deleted template', target);
		case 'template.group': {
			const group = text(details.group);
			return group
				? {
						short: 'Moved the template to a group',
						title: [say('Moved template '), target, say(' to group '), quote(group)]
					}
				: {
						short: 'Took the template out of its group',
						title: [say('Took template '), target, say(' out of its group')]
					};
		}
		case 'template_group.create':
			return on('Made template group', target);
		case 'template_group.update':
			return {
				short: 'Renamed a template group',
				title: [say('Renamed a template group to '), target]
			};
		case 'template_group.delete':
			return on('Deleted template group', target);
		case 'template_group.order':
			return { short: 'Reordered the template groups' };

		case 'server.create': {
			const from = text(details.from);
			return from
				? {
						short: 'Copied the server from another panel',
						title: [say('Copied server '), target, say(' from another panel')],
						detail: [say('From '), quote(from)]
					}
				: { short: 'Created the server', title: [say('Created server '), target] };
		}
		case 'migration.connect': {
			const host = text(details.host);
			return { short: 'Connected to another panel', detail: host ? [quote(host)] : [] };
		}
		case 'user.migrate':
			return on('Made an account from another panel for', target);
		case 'server.delete':
			return { short: 'Deleted the server', title: [say('Deleted server '), target] };
		case 'power.start':
			return { short: 'Started the server', title: [say('Started '), target] };
		case 'power.stop':
			return { short: 'Stopped the server', title: [say('Stopped '), target] };
		case 'power.restart':
			return { short: 'Restarted the server', title: [say('Restarted '), target] };
		case 'power.kill':
			return { short: 'Killed the server', title: [say('Killed '), target] };
		case 'server.crash':
			return { short: 'The server crashed', title: [target, say(' crashed')] };
		case 'server.crash_restart':
			return {
				short: 'Restarted after a crash',
				title: [say('Restarted '), target, say(' after a crash')]
			};
		case 'server.reinstall':
			return { short: 'Reinstalled the server', title: [say('Reinstalled '), target] };
		case 'software.change': {
			const software = [text(details.kind), text(details.version)].filter(Boolean).join(' ');
			return {
				short: 'Began a change of software',
				title: [say('Began to change the software of '), target],
				detail: software ? [quote(software)] : []
			};
		}
		case 'content.install':
		case 'content.remove':
		case 'content.update':
		case 'content.enable':
		case 'content.disable': {
			const [verb, past] = {
				'content.install': ['Installed', 'on'],
				'content.remove': ['Removed', 'from'],
				'content.update': ['Began to update', 'on'],
				'content.enable': ['Turned on', 'on'],
				'content.disable': ['Turned off', 'on']
			}[entry.action];
			return {
				short: `${verb} mods or plugins`,
				title: [say(`${verb} mods or plugins ${past} `), target],
				detail: some(list(details.names))
			};
		}
		case 'modpack.install': {
			const pack = [text(details.name), text(details.version)].filter(Boolean).join(' ');
			return {
				short: 'Began to install a modpack',
				title: [say('Began to install a modpack on '), target],
				detail: pack ? [quote(pack)] : []
			};
		}
		case 'git.link':
		case 'git.update':
		case 'git.unlink':
		case 'git.confirm_host':
		case 'git.secret':
		case 'git.deploy': {
			const [short, sentence] = {
				'git.link': ['Linked a Git repository', 'Linked a Git repository to '],
				'git.update': ['Changed a Git link', 'Changed a Git link of '],
				'git.unlink': ['Removed a Git link', 'Removed a Git link from '],
				'git.confirm_host': ['Confirmed a Git host key', 'Confirmed a Git host key for '],
				'git.secret': ['Made a new webhook secret', 'Made a new webhook secret for '],
				'git.deploy': ['Began a Git deploy', 'Began to deploy from Git to ']
			}[entry.action];
			const host = text(details.host);
			const commit = text(details.commit);
			const folder = text(details.folder);
			return {
				short,
				title: [say(sentence), target],
				detail: [
					...(host ? [say('From '), quote(host)] : []),
					...(folder ? [say(' into '), quote(folder)] : []),
					...(commit ? [say(' at '), quote(commit.slice(0, 7))] : [])
				]
			};
		}
		case 'wipe.run': {
			const name = text(details.name);
			return {
				short: 'Began a wipe',
				title: [say('Began to wipe '), target],
				detail: name ? [quote(name)] : []
			};
		}
		case 'change.rollback': {
			const title = text(details.title);
			return {
				short: 'Rolled back a change',
				title: [say('Rolled back a change of '), target],
				detail: title ? [quote(title)] : []
			};
		}
		case 'change.cancel':
			return { short: 'Cancelled a change', title: [say('Cancelled a change of '), target] };
		case 'change.failed':
			return { short: 'A change failed', title: [say('A change of '), target, say(' failed')] };
		case 'server.sleep': {
			const minutes = number(details.after_minutes);
			return {
				short: 'Changed when the server sleeps',
				title: [say('Changed when '), target, say(' sleeps')],
				detail: [say(minutes === undefined ? 'Never' : `After ${minutes} minutes`)]
			};
		}
		case 'server.clone': {
			const from = text(details.from);
			const to = text(details.to);
			return {
				short: 'Cloned a server',
				title: from && to ? [say('Cloned '), quote(from), say(' into '), quote(to)] : undefined,
				detail: from && to ? [quote(from), say(' into '), quote(to)] : []
			};
		}
		case 'server.import': {
			const host = text(details.host);
			return {
				short: 'Imported files over SFTP',
				title: [say('Imported files into '), target, ...(host ? [say(' from '), quote(host)] : [])],
				detail: host ? [say('From '), quote(host)] : []
			};
		}
		case 'private_network.create':
			return on('Added private network', target);
		case 'private_network.update':
			return on('Renamed private network', target);
		case 'private_network.delete':
			return on('Removed private network', target);
		case 'private_network.join':
		case 'private_network.leave': {
			const network = text(details.network);
			const alias = text(details.alias);
			const joined = entry.action === 'private_network.join';
			return {
				short: joined ? 'Joined a private network' : 'Left a private network',
				title: network ? [target, say(joined ? ' joined ' : ' left '), quote(network)] : undefined,
				detail: [
					...(network ? [quote(network)] : []),
					...(alias ? [say(' as '), quote(alias)] : [])
				]
			};
		}
		case 'database.export':
			return thing('Exported', 'a database', 'database');
		case 'database.import':
			return thing('Imported SQL into', 'a database', 'database');
		case 'trash.restore':
			return { short: count > 1 ? `Restored ${count} items from the trash` : 'Restored an item' };
		case 'trash.empty': {
			const gone = number(details.count);
			return {
				short:
					gone === undefined
						? 'Emptied the trash'
						: `Deleted ${gone === 1 ? 'an item' : `${gone} items`} from the trash for good`
			};
		}

		case 'votifier.test': {
			const player = text(details.player);
			return {
				short: 'Sent a test vote',
				detail: player === undefined ? [] : [say(`For ${player}`)]
			};
		}

		case 'network.add':
		case 'network.update':
		case 'network.remove': {
			const port = number(details.port);
			const short = {
				'network.add': 'Added a port',
				'network.update': 'Changed a port',
				'network.remove': 'Removed a port'
			}[entry.action];
			return { short, detail: port === undefined ? [] : [say(`Port ${port}`)] };
		}
		case 'network.settings': {
			const limit = number(details.limit);
			return {
				short: 'Changed the port limit',
				detail: limit === undefined ? [] : [say(`Allow ${limit} extra`)]
			};
		}
		case 'server.rename': {
			const from = text(details.from);
			return {
				short: 'Renamed the server',
				title: [say('Renamed server '), target],
				detail: from ? [say('Was '), quote(from)] : []
			};
		}
		case 'server.settings': {
			// Only what changed is there.
			const facts: Part[] = [];
			const add = (...parts: Part[]) =>
				facts.push(...(facts.length > 0 ? [say('. ')] : []), ...parts);
			const owner = text(details.owner);
			if (owner) add(say('Owner: '), quote(owner));
			if (details.limits !== undefined) add(say('Limits'));
			if (details.tags !== undefined) {
				const tags = list(details.tags);
				add(say('Tags: '), ...(tags.length > 0 ? some(tags, tags.length, 10) : [say('none')]));
			}
			return { short: 'Changed the server settings', detail: facts };
		}
		case 'server.suspend':
			return { short: 'Suspended the server', title: [say('Suspended '), target] };
		case 'server.unsuspend':
			return {
				short: 'Lifted the suspension',
				title: [say('Lifted the suspension of '), target]
			};
		case 'server.mounts': {
			const mounts = list(details.mounts);
			return {
				short: 'Changed the mounts',
				detail: mounts.length > 0 ? some(mounts, mounts.length, 10) : [say('None')]
			};
		}
		case 'mount.create':
			return on('Added mount', target);
		case 'mount.update':
			return on('Changed mount', target);
		case 'mount.delete':
			return on('Deleted mount', target);
		case 'server.move':
		case 'server.move_failed': {
			const from = text(details.from);
			const to = text(details.to);
			const failed = entry.action === 'server.move_failed';
			return {
				short: failed ? 'A move to another node failed' : 'Began a move to another node',
				title: failed ? [say('Moving '), target, say(' failed')] : [say('Began moving '), target],
				detail: from && to ? [say('From '), quote(from), say(' to '), quote(to)] : []
			};
		}

		case 'backup.create':
			return thing('Started', 'a backup', 'backup');
		case 'backup.delete':
			return thing('Deleted', 'a backup', 'backup');
		case 'backup.update':
			return thing(
				'Changed',
				'a backup',
				'backup',
				...changes(details.locked === true && 'Locked', details.locked === false && 'Unlocked')
			);
		case 'backup.cancel':
			return thing('Cancelled', 'a backup', 'backup');
		case 'backup.restore':
			return thing('Restored', 'a backup', 'backup');
		case 'backup.download':
			return thing('Downloaded', 'a backup', 'backup');
		case 'backup.settings': {
			const facts: Part[] = [];
			// A missing key did not change; a null storage is the node's own disk.
			if ('storage' in details) {
				const storage = text(details.storage);
				facts.push(
					say('Store new backups in '),
					storage ? quote(storage) : say('the node’s own disk')
				);
			}
			const limit = number(details.limit);
			if (limit !== undefined) facts.push(say(`${facts.length > 0 ? '. ' : ''}Keep ${limit}`));
			return { short: 'Changed the backup settings', detail: facts };
		}

		case 'schedule.create':
			return thing('Created', 'a schedule', 'schedule');
		case 'schedule.update':
			return thing(
				'Changed',
				'a schedule',
				'schedule',
				...changes(details.enabled === true && 'Turned on', details.enabled === false && 'Paused')
			);
		case 'schedule.delete':
			return thing('Deleted', 'a schedule', 'schedule');
		case 'schedule.run':
			return thing('Ran', 'a schedule', 'schedule');

		case 'database.create':
			return thing('Created', 'a database', 'database');
		case 'database.delete':
			return thing('Deleted', 'a database', 'database');
		case 'database.password':
			return thing('Made a new password for', 'a database', 'database');
		case 'database.password_view':
			return thing('Saw the password of', 'a database', 'database');
		case 'database.settings': {
			const limit = number(details.limit);
			return {
				short: 'Changed the database limit',
				detail: limit === undefined ? [] : [say(`Limit ${limit}`)]
			};
		}

		case 'backup_storage.create':
			return on('Added backup storage', target);
		case 'backup_storage.update':
			return on('Changed backup storage', target);
		case 'backup_storage.delete':
			return on('Deleted backup storage', target);
		case 'database_host.create':
			return on('Added database host', target);
		case 'database_host.update':
			return on('Changed database host', target);
		case 'database_host.delete':
			return on('Deleted database host', target);

		case 'domain.create':
		case 'domain.delete': {
			const added = entry.action === 'domain.create';
			const hostname = text(details.hostname);
			return {
				short: added ? 'Added an address' : 'Removed an address',
				title: hostname
					? [
							say(added ? 'Added address ' : 'Removed address '),
							quote(hostname),
							...(entry.target?.name ? [say(added ? ' to ' : ' from '), target] : [])
						]
					: undefined,
				detail: hostname ? [quote(hostname)] : []
			};
		}
		case 'integration.update': {
			const said = [
				details.enabled === true && 'turned on',
				details.enabled === false && 'turned off',
				details.key === 'set' && 'new key',
				details.key === 'removed' && 'key removed'
			]
				.filter(Boolean)
				.join(', ');
			return {
				...on('Changed mod source', target),
				detail: said ? [say(said)] : []
			};
		}
		case 'extension.install':
		case 'extension.update':
		case 'extension.enable':
		case 'extension.disable':
		case 'extension.settings':
		case 'extension.remove': {
			const verb = {
				'extension.install': 'Installed extension',
				'extension.update': 'Updated extension',
				'extension.enable': 'Turned on extension',
				'extension.disable': 'Turned off extension',
				'extension.settings': 'Changed the settings of extension',
				'extension.remove': 'Removed extension'
			}[entry.action];
			const version = text(details.version);
			const granted = list(details.grants);
			const detail = version ? [say('Version '), quote(version)] : [];
			if (granted.length > 0) {
				detail.push(
					say(`${detail.length > 0 ? '. ' : ''}May: `),
					...some(granted, granted.length, 5)
				);
			}
			// One that failed is switched off by the panel itself.
			return { ...on(verb, target), detail };
		}
		case 'banner.set':
		case 'banner.remove': {
			const verb = entry.action === 'banner.set' ? 'Set a banner with' : 'Removed a banner of';
			const title = text(details.banner);
			return { ...on(verb, target), detail: title ? [quote(title)] : [] };
		}
		case 'status.settings':
		case 'status.servers':
		case 'status.incident':
		case 'status.incident_remove': {
			const verb = {
				'status.settings': 'Changed the public status page of',
				'status.servers': 'Chose the servers of the status page of',
				'status.incident': 'Published an incident with',
				'status.incident_remove': 'Removed an incident of'
			}[entry.action];
			const title = text(details.incident);
			return { ...on(verb, target), detail: title ? [quote(title)] : [] };
		}
		case 'dns_credential.create':
			return on('Added Cloudflare token', target);
		case 'dns_credential.update':
			return on('Changed Cloudflare token', target);
		case 'dns_credential.delete':
			return on('Deleted Cloudflare token', target);
		case 'shared_domain.create':
			return on('Shared domain', target);
		case 'shared_domain.update':
			return on('Changed shared domain', target);
		case 'shared_domain.delete':
			return on('Stopped sharing domain', target);
		case 'notification.create':
		case 'notification.update':
		case 'notification.delete': {
			const verb = {
				'notification.create': 'Added',
				'notification.update': 'Changed',
				'notification.delete': 'Deleted'
			}[entry.action];
			const channel = text(details.channel);
			const by = { discord: 'Discord', email: 'Email', webhook: 'Webhook' }[channel ?? ''];
			return { ...on(`${verb} notification`, target), detail: by ? [say(by)] : [] };
		}

		case 'auth.password_reset_request':
			return entry.target?.name
				? {
						short: 'Asked for a password reset link',
						title: [say('A password reset link was asked for '), target]
					}
				: { short: 'Asked for a password reset link' };
		case 'ssh_key.create':
			return on('Added SSH key', target);
		case 'ssh_key.delete':
			return on('Deleted SSH key', target);
		case 'settings.email':
			return { short: 'Changed the email settings' };
		case 'settings.email_off':
			return { short: 'Turned email off' };
		case 'branding.update': {
			const parts = (Array.isArray(details.changed) ? details.changed : []).flatMap(
				(part) => text(part)?.replaceAll('_', ' ') ?? []
			);
			return { short: 'Changed the branding', detail: [say(parts.join(', '))] };
		}
		case 'member.invite':
			return on('Invited', target);
		case 'member.invite_withdraw':
			return on('Withdrew the invite for', target);

		case 'files.write':
			return items('Edited', 'a file');
		case 'files.create_directory':
			return items('Created', 'a folder');
		case 'files.delete': {
			const words = items('Deleted', 'an item');
			return details.permanent === true ? { ...words, short: `${words.short} for good` } : words;
		}
		case 'files.compress':
			return items('Compressed', 'an item');
		case 'files.extract':
			return items('Extracted', 'an archive');
		case 'files.download':
			return items('Downloaded', 'a file');
		case 'files.rename': {
			const from = text(details.from);
			const to = text(details.to);
			return {
				short: 'Renamed or moved an item',
				detail: from && to ? [quote(from), say(' to '), quote(to)] : []
			};
		}
		case 'sftp.login': {
			const key = text(details.key);
			return {
				short: 'Signed in over SFTP',
				detail: key ? [say('With the SSH key '), quote(key)] : []
			};
		}
		case 'sftp.password':
			return { short: 'Set an SFTP password' };
		case 'sftp.password_delete':
			return { short: 'Removed their SFTP password' };
		case 'console.command': {
			const command = text(details.command);
			return { short: 'Ran a command', detail: command ? [quote(command)] : [] };
		}
		case 'player.kick':
		case 'player.ban':
		case 'player.unban':
		case 'player.op':
		case 'player.deop':
		case 'player.whitelist':
		case 'player.unwhitelist':
		case 'player.message':
		case 'player.teleport': {
			const player = text(details.player);
			// The whitelist switch is recorded as `player.whitelist` too, without a player.
			if (!player && typeof details.enabled === 'boolean') {
				return { short: `Turned the whitelist ${details.enabled ? 'on' : 'off'}` };
			}
			return { short: playerActions[entry.action], detail: player ? [quote(player)] : [] };
		}
		case 'world.reset':
		case 'world.import':
		case 'world.use': {
			const name = text(details.name);
			const dimension = text(details.dimension);
			const short = {
				'world.reset': dimension ? 'Reset a dimension' : 'Reset a world',
				'world.import': 'Imported a world',
				'world.use': 'Changed the world in use'
			}[entry.action];
			const detail = name ? [quote(name)] : [];
			if (dimension) detail.push(say(', '), quote(dimension));
			return { short, detail };
		}
		case 'config.update': {
			const path = text(details.path);
			const keys = list(details.keys);
			const detail = path ? [quote(path)] : [];
			if (keys.length > 0) detail.push(say('. Settings: '), ...some(keys, keys.length, 4));
			return { short: 'Changed a config file', detail };
		}
		case 'icon.update':
			return { short: 'Changed the server icon' };
		case 'icon.remove':
			return { short: 'Removed the server icon' };
		case 'log.share': {
			const path = text(details.path);
			return { short: 'Shared a log on mclo.gs', detail: path ? [quote(path)] : [] };
		}
		case 'startup.update':
		case 'server.upgrade': {
			const facts: Part[] = [];
			const add = (...parts: Part[]) =>
				facts.push(...(facts.length > 0 ? [say('. ')] : []), ...parts);
			const version = number(details.version);
			if (version !== undefined) add(say(`Template version ${version}`));
			const variables = list(details.variables);
			if (variables.length > 0) add(say('Variables: '), ...some(variables, variables.length, 4));
			const hidden = number(details.hidden);
			if (hidden) add(say(`${hidden} hidden ${hidden === 1 ? 'variable' : 'variables'}`));
			const image = text(details.image);
			if (image) add(say('Image: '), quote(image));
			if (details.command === true) add(say('The startup command'));
			return {
				short:
					entry.action === 'server.upgrade'
						? 'Upgraded the template'
						: 'Changed the startup settings',
				detail: facts
			};
		}
		case 'member.add':
		case 'member.update':
		case 'member.remove': {
			const server = text(details.server);
			const where = server ? [quote(server)] : [say('a server')];
			const added = list(details.added);
			const removed = list(details.removed);
			const detail: Part[] = [target];
			if (added.length > 0) detail.push(say(`. Added: ${labels(added)}`));
			if (removed.length > 0) detail.push(say(`. Removed: ${labels(removed)}`));
			if (entry.action === 'member.add') {
				return {
					short: 'Added a member',
					title: [say('Added '), target, say(' to '), ...where],
					detail
				};
			}
			if (entry.action === 'member.remove') {
				return {
					short: 'Removed a member',
					title: [say('Removed '), target, say(' from '), ...where],
					detail: [target]
				};
			}
			return {
				short: 'Changed permissions',
				title: [say('Changed '), target, say(' on '), ...where],
				detail
			};
		}
	}
	return undefined;
}

/** An entry in words. An action this version does not know is shown by its name. */
export function describe(entry: AuditEntry): Described {
	const known = words(entry);
	if (!known) return { title: [say(entry.action)], short: entry.action, detail: [] };

	const detail = (known.detail ?? []).filter((part) => part.text);
	let title = known.title?.filter((part) => part.text);
	if (!title) {
		title = [say(known.short)];
		// What was done on a server says which one, where the sentence does not already.
		if (entry.category === 'server' && entry.target?.kind === 'server' && entry.target.name) {
			title.push(say(' on '), quote(entry.target.name));
		}
	}
	return { title, short: known.short, detail };
}

export interface Who {
	name: string;
	/** Whether a person chose the name. */
	untrusted: boolean;
	/** A second line, as for an API key. */
	via: string;
	initials: string;
}

/** Who did it. */
export function who(entry: AuditEntry): Who {
	const { actor } = entry;
	const letters = (name: string) => Array.from(name.trim()).slice(0, 2).join('').toUpperCase();
	switch (actor.kind) {
		case 'user':
		case 'api_key': {
			const name = actor.name ?? 'Deleted user';
			return {
				name,
				untrusted: actor.name !== null,
				via: actor.kind === 'api_key' ? `API key ${actor.api_key_name ?? ''}`.trim() : '',
				initials: actor.name ? letters(actor.name) : '–'
			};
		}
		case 'node':
			return {
				name: actor.name ?? 'Node',
				untrusted: actor.name !== null,
				via: 'Node',
				initials: 'N'
			};
		case 'system':
			const name = branding.name;
			return { name, untrusted: false, via: '', initials: name.slice(0, 1).toUpperCase() };
		default:
			return { name: 'Unknown', untrusted: false, via: '', initials: '–' };
	}
}

const stampFormat = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'short',
	hour: '2-digit',
	minute: '2-digit',
	second: '2-digit',
	hourCycle: 'h23'
});
const stampWithYear = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'short',
	year: 'numeric',
	hour: '2-digit',
	minute: '2-digit',
	second: '2-digit',
	hourCycle: 'h23'
});
const clock = new Intl.DateTimeFormat('en-GB', {
	hour: '2-digit',
	minute: '2-digit',
	hourCycle: 'h23'
});
const day = new Intl.DateTimeFormat('en-GB', { day: 'numeric', month: 'short' });
const dayWithYear = new Intl.DateTimeFormat('en-GB', {
	day: 'numeric',
	month: 'short',
	year: 'numeric'
});

const sameYear = (at: number, now: number) =>
	new Date(at).getFullYear() === new Date(now).getFullYear();

/** "26 Dec 21:22:10", to the second. */
export function stamp(at: number, now: number): string {
	return (sameYear(at, now) ? stampFormat : stampWithYear).format(at).replace(',', '');
}

/** "Just now", "2 hours ago", "Yesterday, 19:02", "23 Dec, 18:40". */
export function when(at: number, now: number): string {
	const minutes = Math.floor((now - at) / 60_000);
	if (minutes < 1) return 'Just now';
	if (minutes < 60) return minutes === 1 ? '1 minute ago' : `${minutes} minutes ago`;
	const midnight = (time: number) => new Date(time).setHours(0, 0, 0, 0);
	const days = Math.round((midnight(now) - midnight(at)) / 86_400_000);
	if (days === 0) {
		const hours = Math.floor(minutes / 60);
		return hours === 1 ? '1 hour ago' : `${hours} hours ago`;
	}
	if (days === 1) return `Yesterday, ${clock.format(at)}`;
	return `${(sameYear(at, now) ? day : dayWithYear).format(at)}, ${clock.format(at)}`;
}
