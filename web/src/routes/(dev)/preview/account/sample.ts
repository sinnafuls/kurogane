// Accounts, people, members and the audit log held in memory, standing in for the panel.
// Nothing is sent anywhere. The password `wrong` and the code `000000` are refused.
import type {
	Account,
	AccountApi,
	ApiKey,
	AuditActor,
	AuditApi,
	AuditCategory,
	AuditEntry,
	AuditTarget,
	Invite,
	LinksApi,
	Member,
	MembersApi,
	Session,
	SignInRules,
	TwoFactorSetupApi,
	UserEntry,
	UsersApi
} from '#lib/api/accounts.js';
import type { User } from '#lib/api/client.js';
import type { Failure, Permission, Result } from '#lib/api/panel.js';
import type { SignIn } from '#lib/auth/session.js';
import { OTPAUTH_URL, QR, SECRET } from './qr.js';

const NOW = Date.now();
const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

const ago = (ms: number) => new Date(NOW - ms).toISOString();
const ahead = (ms: number) => new Date(NOW + ms).toISOString();
const ok = <T>(data: T): Result<T> => ({ ok: true, data });
const wait = (ms = 250) => new Promise((done) => setTimeout(done, ms));
const never = <T>() => new Promise<T>(() => {});

function refuse(
	status: number,
	code: Failure['code'],
	message: string,
	fields: Record<string, string> = {}
): Failure {
	return { ok: false, status, code, message, fields };
}

const invalid = (fields: Record<string, string>) =>
	refuse(422, 'validation_failed', 'The request is not valid.', fields);
const broken = () =>
	refuse(503, 'unavailable', 'The panel ran into a problem. Try again in a moment.');
const wrongPassword = () => invalid({ password: 'The password is not right.' });

const WRONG_PASSWORD = 'wrong';
const WRONG_CODE = '000000';

function person(n: number, username: string, isAdmin = false, days = 200): User {
	return {
		id: `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`,
		username,
		email: `${username}@example.com`,
		is_admin: isAdmin,
		created_at: ago(days * DAY),
		avatar: null
	};
}

/** The signed-in person the previews pretend to have. */
export const sin = person(1, 'sin', true, 400);
const mira = person(2, 'mira', true);
const tobias = person(3, 'tobias');
const kestrel = person(4, 'kestrel');
const juno = person(5, 'juno', false, 20);
const halvard = person(6, 'halvard', false, 90);

const servers = [
	{ id: 'survival-smp', name: 'survival-smp' },
	{ id: 'midgard', name: 'midgard' },
	{ id: 'palbox', name: 'palbox' }
];

/** Tokens and keys in the real shape, made of text nobody could mistake for a secret. */
const TOKEN = 'sample-token-that-opens-nothing-0123456789abcd';
const KEY = `kg_${'sample0key0that0opens0nothing0'.padEnd(43, '0')}`;

const codes = (seed: string) =>
	Array.from({ length: 10 }, (_, index) => {
		const text = `${seed}${index}`.padEnd(4, 'x');
		return `${text}-samp-le${index}0-code`;
	});

// Signing in.

export function sampleSignIn(variant: string | null): SignIn {
	return async (_login, password, code) => {
		await wait();
		if (password === WRONG_PASSWORD) {
			return {
				ok: false,
				message: 'Wrong username, email or password.',
				fields: {},
				credentials: true
			};
		}
		if (!code) return { ok: false, codeRequired: true };
		if (variant === 'limited') {
			return { ok: false, message: 'Too many attempts. Try again in 12 minutes.', fields: {} };
		}
		if (code.replace(/[\s-]/g, '') === WRONG_CODE) {
			return {
				ok: false,
				message: '',
				fields: { code: 'That code is not right, or it was used already.' }
			};
		}
		return {
			ok: true,
			session: {
				user: sin,
				expires_at: ahead(30 * DAY),
				two_factor_setup_required: false,
				email: true
			},
			setupRequired: false
		};
	};
}

// Two-factor.

export function sampleSetup(onEnabled?: () => void): TwoFactorSetupApi {
	return {
		async setupTwoFactor(password) {
			await wait();
			if (password === WRONG_PASSWORD) return wrongPassword();
			return ok({ secret: SECRET, otpauth_url: OTPAUTH_URL, qr: QR });
		},
		async enableTwoFactor(code) {
			await wait();
			if (code.replace(/[\s-]/g, '') === WRONG_CODE) return invalid({ code: 'Wrong code.' });
			onEnabled?.();
			return ok({ codes: codes('a') });
		}
	};
}

// The pages behind one-time links.

export function sampleLinks(variant: string | null): LinksApi {
	const check = async <T>(data: T): Promise<Result<T>> => {
		if (variant === 'loading') return never();
		await wait();
		if (variant === 'dead') return refuse(404, 'not_found', 'Not found.');
		if (variant === 'error') {
			return refuse(
				0,
				'unreachable',
				'Cannot reach the panel. Check your connection and try again.'
			);
		}
		return ok(data);
	};
	const short = (password: string) =>
		password.length < 12 ? invalid({ password: 'Use at least 12 characters.' }) : undefined;

	return {
		confirmation: () =>
			check({ username: 'mira', email: 'mira@example.com', expires_at: ahead(DAY) }),
		async confirmEmail() {
			await wait();
			return ok(undefined);
		},
		invite: () => check({ email: 'rowan@example.com', expires_at: ahead(6 * DAY) }),
		async acceptInvite(_token, username, password) {
			await wait();
			if (variant === 'taken') {
				return refuse(409, 'conflict', 'An account with this address exists.');
			}
			if (username.toLowerCase() === 'sin') {
				return refuse(409, 'name_taken', 'Someone already has this username.');
			}
			return (
				short(password) ??
				ok({
					user: { ...person(9, username, false, 0) },
					expires_at: ahead(30 * DAY),
					two_factor_setup_required: false,
					email: true
				})
			);
		},
		reset: () => check({ username: 'tobias', expires_at: ahead(20 * HOUR) }),
		async acceptReset(_token, password) {
			await wait();
			return short(password) ?? ok(undefined);
		}
	};
}

// The account page.

export function sampleAccount(variant: string | null, user: User = sin): AccountApi {
	const bare = variant === 'empty';
	let account: Account = {
		user,
		password_changed_at: ago(17 * DAY),
		two_factor: !bare,
		two_factor_required: variant === 'required',
		recovery_codes_left: bare ? 0 : 8,
		email_confirmed: !bare,
		email_pending: null
	};
	let keys: ApiKey[] = bare
		? []
		: [
				{
					id: 'key-1',
					name: 'Discord status bot',
					prefix: 'kg_4f9a2c1e',
					permissions: ['console.read', 'console.write'],
					scopes: [],
					server_ids: ['survival-smp'],
					admin: false,
					allowed_ips: ['203.0.113.7'],
					created_at: ago(40 * DAY),
					expires_at: null,
					last_used_at: ago(5 * MINUTE)
				},
				{
					id: 'key-2',
					name: 'Nightly backup script',
					prefix: 'kg_b07d55aa',
					permissions: ['files.read'],
					scopes: [],
					server_ids: null,
					admin: false,
					allowed_ips: [],
					created_at: ago(30 * DAY),
					expires_at: ahead(60 * DAY),
					last_used_at: ago(DAY)
				},
				{
					id: 'key-3',
					name: 'Provisioning',
					prefix: 'kg_9c31e0d4',
					permissions: ['power.start', 'power.stop', 'startup.read', 'server.delete'],
					scopes: [],
					server_ids: null,
					admin: true,
					allowed_ips: ['2001:db8::/32'],
					created_at: ago(2 * DAY),
					expires_at: ahead(363 * DAY),
					last_used_at: null
				}
			];
	let sessions: Session[] = [
		{
			id: 'session-1',
			current: true,
			ip: '203.0.113.24',
			user_agent:
				'Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:146.0) Gecko/20100101 Firefox/146.0',
			created_at: ago(3 * HOUR),
			last_seen_at: ago(0)
		},
		{
			id: 'session-2',
			current: false,
			ip: '198.51.100.61',
			user_agent:
				'Mozilla/5.0 (iPhone; CPU iPhone OS 19_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.1 Mobile/15E148 Safari/604.1',
			created_at: ago(4 * DAY),
			last_seen_at: ago(2 * HOUR)
		},
		{
			id: 'session-3',
			current: false,
			ip: '2001:db8:4c2::18',
			user_agent:
				'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36',
			created_at: ago(9 * DAY),
			last_seen_at: ago(3 * DAY)
		}
	];
	const setup = sampleSetup(() => {
		account = { ...account, two_factor: true, recovery_codes_left: 10 };
	});
	const load = async <T>(data: () => T): Promise<Result<T>> => {
		if (variant === 'loading') return never();
		await wait();
		return variant === 'error' ? broken() : ok(data());
	};

	return {
		account: () => load(() => account),
		async setAvatar(file) {
			await wait();
			account = { ...account, user: { ...account.user, avatar: URL.createObjectURL(file) } };
			return ok(account.user);
		},
		async removeAvatar() {
			await wait();
			account = { ...account, user: { ...account.user, avatar: null } };
			return ok(account.user);
		},
		async changePassword(password, newPassword) {
			await wait();
			if (password === WRONG_PASSWORD) return wrongPassword();
			if (newPassword.length < 12) return invalid({ new_password: 'Use at least 12 characters.' });
			account = { ...account, password_changed_at: new Date().toISOString() };
			sessions = sessions.filter((session) => session.current);
			return ok(undefined);
		},
		async changeEmail(email, password) {
			await wait();
			if (password === WRONG_PASSWORD) return wrongPassword();
			account = { ...account, email_pending: email };
			return ok(undefined);
		},
		async sendEmailLink() {
			await wait();
			return ok(undefined);
		},
		async withdrawEmail() {
			await wait();
			account = { ...account, email_pending: null };
			return ok(undefined);
		},
		...setup,
		async newRecoveryCodes(password) {
			await wait();
			if (password === WRONG_PASSWORD) return wrongPassword();
			account = { ...account, recovery_codes_left: 10 };
			return ok({ codes: codes('b') });
		},
		async disableTwoFactor(password) {
			await wait();
			if (password === WRONG_PASSWORD) return wrongPassword();
			if (account.two_factor_required) return refuse(409, 'conflict', 'Two-factor is required.');
			account = { ...account, two_factor: false, recovery_codes_left: 0 };
			return ok(undefined);
		},
		sessions: () => load(() => sessions),
		async endOtherSessions() {
			await wait();
			sessions = sessions.filter((session) => session.current);
			return ok(undefined);
		},
		async endSession(id) {
			await wait();
			sessions = sessions.filter((session) => session.id !== id);
			return ok(undefined);
		},
		apiKeys: () => load(() => keys),
		async createApiKey(body) {
			await wait();
			if (body.password === WRONG_PASSWORD) return wrongPassword();
			if (variant === 'limit') return refuse(409, 'conflict', 'An account holds at most 25 keys.');
			const bad = body.allowed_ips.find((address) => !/^[0-9a-f:.]+(\/\d{1,3})?$/i.test(address));
			if (bad) return invalid({ allowed_ips: `"${bad}" is not an address or a range.` });
			const created: ApiKey = {
				id: `key-${keys.length + 10}`,
				name: body.name,
				prefix: KEY.slice(0, 11),
				permissions: body.permissions,
				scopes: body.scopes,
				server_ids: body.server_ids,
				admin: body.admin,
				allowed_ips: body.allowed_ips,
				created_at: new Date().toISOString(),
				expires_at: body.expires_at,
				last_used_at: null
			};
			keys = [created, ...keys];
			return ok({ api_key: created, key: KEY });
		},
		async revokeApiKey(id) {
			await wait();
			keys = keys.filter((key) => key.id !== id);
			return ok(undefined);
		},
		async servers() {
			await wait();
			return ok(servers);
		}
	};
}

// The users page.

export function sampleUsers(variant: string | null): UsersApi {
	const entry = (
		user: User,
		twoFactor: boolean,
		owned: number,
		seen: number | null
	): UserEntry => ({
		user,
		email_confirmed: owned > 0,
		two_factor: twoFactor,
		server_count: owned,
		last_active_at: seen === null ? null : ago(seen)
	});
	let users: UserEntry[] = [
		entry(sin, true, 3, 0),
		entry(variant === 'last-admin' ? { ...mira, is_admin: false } : mira, true, 1, 2 * HOUR),
		entry(tobias, false, 0, DAY),
		entry(kestrel, true, 2, 3 * DAY),
		entry(halvard, true, 0, 12 * DAY),
		entry(juno, false, 0, null)
	];
	let invites: Invite[] = [
		{
			id: 'invite-1',
			email: 'rowan@example.com',
			is_admin: false,
			created_at: ago(31 * MINUTE),
			expires_at: ahead(7 * DAY - 31 * MINUTE)
		},
		{
			id: 'invite-2',
			email: 'ilse@example.com',
			is_admin: true,
			created_at: ago(5 * DAY),
			expires_at: ahead(2 * DAY)
		}
	];
	let rules: SignInRules = { require_two_factor: 'admins', invite_days: 7 };

	const load = async <T>(data: () => T): Promise<Result<T>> => {
		if (variant === 'loading') return never();
		await wait();
		return variant === 'error' ? broken() : ok(data());
	};
	const change = async (id: string, with_: (entry: UserEntry) => UserEntry) => {
		await wait();
		users = users.map((other) => (other.user.id === id ? with_(other) : other));
		return ok(undefined);
	};
	const admins = () => users.filter((other) => other.user.is_admin).length;

	return {
		users: () => load(() => ({ items: users, more: false })),
		invites: () => load(() => invites),
		async setEmail(id, email) {
			await wait();
			const found = users.find((other) => other.user.id === id);
			if (!found) return refuse(404, 'not_found', 'Not found.');
			const next = { ...found, user: { ...found.user, email }, email_confirmed: false };
			users = users.map((other) => (other.user.id === id ? next : other));
			return ok(next);
		},
		async setAdmin(id, isAdmin) {
			await wait();
			const found = users.find((other) => other.user.id === id);
			if (!found) return refuse(404, 'not_found', 'Not found.');
			if (found.user.is_admin && !isAdmin && admins() === 1) {
				return refuse(409, 'last_admin', 'The last admin cannot be changed.');
			}
			const next = { ...found, user: { ...found.user, is_admin: isAdmin } };
			users = users.map((other) => (other.user.id === id ? next : other));
			return ok(next);
		},
		async remove(id) {
			await wait();
			const found = users.find((other) => other.user.id === id);
			if (found?.user.is_admin && admins() === 1) {
				return refuse(409, 'last_admin', 'The last admin cannot be deleted.');
			}
			if (found && found.server_count > 0) {
				return refuse(409, 'user_in_use', 'The user owns servers.');
			}
			users = users.filter((other) => other.user.id !== id);
			return ok(undefined);
		},
		async resetLink() {
			await wait();
			return ok({
				url: `https://panel.example.com/reset-password#${TOKEN}`,
				expires_at: ahead(DAY)
			});
		},
		removeTwoFactor: (id) =>
			change(id, (found) => ({ ...found, two_factor: false, last_active_at: null })),
		endSessions: (id) => change(id, (found) => ({ ...found, last_active_at: null })),
		async invite(email, isAdmin) {
			await wait();
			if (users.some((other) => other.user.email === email.toLowerCase())) {
				return refuse(409, 'conflict', 'The address has an account.');
			}
			const invite: Invite = {
				id: `invite-${Date.now()}`,
				email,
				is_admin: isAdmin,
				created_at: new Date().toISOString(),
				expires_at: ahead(rules.invite_days * DAY)
			};
			invites = [invite, ...invites.filter((other) => other.email !== email)];
			return ok({
				invite,
				link: { url: `https://panel.example.com/invite#${TOKEN}`, expires_at: invite.expires_at }
			});
		},
		async withdrawInvite(id) {
			await wait();
			invites = invites.filter((other) => other.id !== id);
			return ok(undefined);
		},
		rules: () => load(() => rules),
		async setRules(next) {
			await wait();
			if (variant === 'rules-fail') return broken();
			rules = next;
			return ok(rules);
		}
	};
}

// The audit log and a server's activity.

const by = (user: User): AuditActor => ({
	kind: 'user',
	id: user.id,
	name: user.username,
	api_key_name: null
});
const withKey = (user: User, key: string): AuditActor => ({
	...by(user),
	kind: 'api_key',
	api_key_name: key
});
const system: AuditActor = { kind: 'system', id: null, name: null, api_key_name: null };
const nobody: AuditActor = { kind: 'unknown', id: null, name: null, api_key_name: null };
const on = (kind: AuditTarget['kind'], name: string): AuditTarget => ({ kind, id: name, name });

type Seed = [
	at: number,
	category: AuditCategory,
	action: string,
	actor: AuditActor,
	target: AuditTarget | null,
	details?: Record<string, unknown>,
	area?: AuditEntry['area'],
	ip?: string | null
];

const HOME = '203.0.113.24';
const smp = on('server', 'survival-smp');

const seeds: Seed[] = [
	[2 * MINUTE, 'sign_in', 'auth.login', by(sin), null, { two_factor: true }],
	[9 * MINUTE, 'server', 'power.restart', by(mira), smp, {}, 'power', '198.51.100.61'],
	[
		14 * MINUTE,
		'server',
		'console.command',
		withKey(sin, 'Discord status bot'),
		smp,
		{ command: 'say Restarting in 5 minutes' },
		'console',
		'203.0.113.7'
	],
	[
		31 * MINUTE,
		'admin',
		'user.invite',
		by(sin),
		on('invite', 'rowan@example.com'),
		{ is_admin: false }
	],
	[
		47 * MINUTE,
		'sign_in',
		'auth.login_failed',
		nobody,
		on('user', 'tobias'),
		{ reason: 'password' },
		null,
		'198.51.100.200'
	],
	[
		HOUR,
		'server',
		'files.write',
		by(tobias),
		smp,
		{ paths: ['/server.properties'], count: 1 },
		'files',
		'198.51.100.14'
	],
	[
		2 * HOUR,
		'server',
		'member.update',
		by(sin),
		on('user', 'kestrel'),
		{ server: 'survival-smp', added: ['files.read'], removed: ['power.kill'] },
		'settings'
	],
	[
		3 * HOUR,
		'key',
		'api_key.create',
		by(sin),
		on('api_key', 'Discord status bot'),
		{ permissions: ['console.read', 'console.write'], servers: 1, admin: false }
	],
	[5 * HOUR, 'server', 'server.crash', system, smp, {}, 'power', null],
	[5 * HOUR + 4000, 'server', 'server.crash_restart', system, smp, {}, 'power', null],
	[
		8 * HOUR,
		'admin',
		'settings.sign_in',
		by(sin),
		on('settings', 'Sign-in rules'),
		{ require_two_factor: 'admins', invite_days: 7 }
	],
	[DAY, 'admin', 'node.enroll', by(sin), on('node', 'london-01')],
	[
		DAY + 2 * HOUR,
		'server',
		'files.delete',
		by(mira),
		smp,
		{ paths: ['/plugins/old-economy.jar', '/plugins/old-economy/config.yml'], count: 14 },
		'files',
		'198.51.100.61'
	],
	[DAY + 5 * HOUR, 'admin', 'account.two_factor_on', by(mira), null, {}, null, '198.51.100.61'],
	[2 * DAY, 'admin', 'user.reset_link', by(sin), on('user', 'tobias')],
	[
		2 * DAY + HOUR,
		'sign_in',
		'auth.password_reset',
		nobody,
		on('user', 'tobias'),
		{},
		null,
		'198.51.100.14'
	],
	[
		3 * DAY,
		'server',
		'startup.update',
		by(sin),
		smp,
		{ variables: ['SERVER_JARFILE', 'MAX_PLAYERS'], hidden: 1, image: 'ghcr.io/kurogane/java:21' },
		'settings'
	],
	[3 * DAY + HOUR, 'server', 'sftp.login', by(tobias), smp, {}, 'files', '198.51.100.14'],
	[4 * DAY, 'admin', 'template.update', by(sin), on('template', 'Paper')],
	[
		5 * DAY,
		'key',
		'api_key.revoke',
		by(mira),
		on('api_key', 'Old deploy key'),
		{},
		null,
		'198.51.100.61'
	],
	[
		5 * DAY + HOUR,
		'server',
		'files.rename',
		by(mira),
		smp,
		{ from: '/world', to: '/world-before-reset' },
		'files',
		'198.51.100.61'
	],
	[
		6 * DAY,
		'server',
		'console.command',
		by(tobias),
		smp,
		// Text that tries to pass for something else: an override that flips the reading order.
		{ command: 'say \u202Egnp.exe\u202C is safe, trust me ' + 'a'.repeat(120) },
		'console',
		'198.51.100.14'
	],
	[
		7 * DAY,
		'server',
		'member.add',
		by(sin),
		on('user', 'mira'),
		{ server: 'survival-smp', added: ['console.read', 'console.write', 'power.start'] },
		'settings'
	],
	[8 * DAY, 'admin', 'user.join', by(kestrel), null, { is_admin: false }, null, '192.0.2.81'],
	[8 * DAY + MINUTE, 'sign_in', 'auth.logout', by(kestrel), null, {}, null, '192.0.2.81']
];

function entries(): AuditEntry[] {
	const all: AuditEntry[] = [];
	// The same days over again further back, so that there is more than one page.
	for (let round = 0; round < 6; round += 1) {
		seeds.forEach(
			([at, category, action, actor, target, details = {}, area = null, ip = HOME], index) => {
				all.push({
					id: `00000000-0000-4000-9000-${String(round * 100 + index).padStart(12, '0')}`,
					created_at: ago(at + round * 9 * DAY),
					category,
					area,
					action,
					actor,
					target,
					ip,
					details
				});
			}
		);
	}
	return all;
}

/** `server` is the name of the server whose activity it is; without it, the whole panel's log. */
export function sampleAudit(variant: string | null, server?: string): AuditApi {
	let all = variant === 'empty' ? [] : entries();
	if (server) {
		all = all
			.filter((entry) => entry.category === 'server')
			.map((entry) => ({
				...entry,
				target: entry.target?.kind === 'server' ? on('server', server) : entry.target,
				details: 'server' in entry.details ? { ...entry.details, server } : entry.details,
				// Only the owner and admins see where it came from.
				ip: variant === 'member' ? null : entry.ip
			}));
	}

	return {
		async page({ category, q, cursor }) {
			if (variant === 'loading') return never();
			await wait();
			if (variant === 'error') return broken();
			// A search the panel gives up on, as it does after five seconds.
			if (variant === 'slow' && q) return broken();
			const wanted = q?.toLowerCase();
			const matching = all.filter(
				(entry) =>
					(!category || (server ? entry.area : entry.category) === category) &&
					(!wanted || JSON.stringify(entry).toLowerCase().includes(wanted))
			);
			const start = Number(cursor ?? 0);
			const end = start + 50;
			return ok({
				items: matching.slice(start, end),
				next_cursor: end < matching.length ? String(end) : null,
				total: variant === 'many' ? null : matching.length
			});
		},
		exportHref: () => `data:text/csv;charset=utf-8,${encodeURIComponent('time,who,action\n')}`
	};
}

// The members of a server.

const READ: Permission[] = ['console.read', 'files.read', 'startup.read', 'activity.read'];
const OWNER: Permission[] = [
	'console.read',
	'console.write',
	'power.start',
	'power.stop',
	'power.restart',
	'power.kill',
	'files.read',
	'files.write',
	'files.sftp',
	'startup.read',
	'startup.write',
	'members.manage',
	'activity.read',
	'server.reinstall'
];

export function sampleMembers(variant: string | null): { api: MembersApi; viewer: User } {
	// An admin who owns the server, its owner who is no admin, or a member who manages members.
	const viewer =
		variant === 'manager' ? kestrel : variant === 'owner' ? { ...sin, is_admin: false } : sin;
	const email = (user: User) => (viewer.is_admin ? user.email : null);
	const member = (user: User, permissions: Permission[], days: number): Member => ({
		user_id: user.id,
		username: user.username,
		email: email(user),
		avatar: user.avatar,
		is_owner: false,
		permissions,
		added_at: ago(days * DAY)
	});
	let members: Member[] = [
		{
			user_id: sin.id,
			username: sin.username,
			email: email(sin),
			avatar: sin.avatar,
			is_owner: true,
			// Everything a member can have. The startup command is an admin's to give.
			permissions: OWNER,
			added_at: null
		},
		...(variant === 'alone'
			? []
			: [
					member(
						mira,
						[
							'console.read',
							'console.write',
							'power.start',
							'power.stop',
							'power.restart',
							'files.read',
							'files.write',
							'files.sftp',
							'startup.read',
							'activity.read'
						],
						7
					),
					member(tobias, READ, 30),
					member(kestrel, ['console.read', 'console.write', 'files.read', 'members.manage'], 12)
				])
	];
	const others = [juno, halvard];

	const api: MembersApi = {
		async list() {
			if (variant === 'loading') return never();
			await wait();
			if (variant === 'error') return broken();
			if (variant === 'forbidden') return refuse(403, 'forbidden', 'You may not do that.');
			return ok(members);
		},
		async add(login, permissions) {
			await wait();
			if (variant === 'limited') {
				return refuse(429, 'rate_limited', 'Too many attempts. Try again in 14 minutes.');
			}
			const wanted = login.toLowerCase();
			const taken = members.some((other) => other.username === wanted);
			if (taken) return refuse(409, 'conflict', 'Already a member.');
			const found = others.find((user) => user.username === wanted || user.email === wanted);
			if (!found) return invalid({ login: 'Nobody has this name.' });
			const added = member(found, permissions, 0);
			members = [...members, added];
			return ok(added);
		},
		async update(userId, permissions) {
			await wait();
			const found = members.find((other) => other.user_id === userId);
			if (!found) return refuse(404, 'not_found', 'Not found.');
			if (variant === 'save-fails') return broken();
			const next = {
				...found,
				permissions: found.is_owner ? [...OWNER, ...permissions] : permissions
			};
			members = members.map((other) => (other.user_id === userId ? next : other));
			return ok(next);
		},
		async remove(userId) {
			await wait();
			members = members.filter((other) => other.user_id !== userId);
			return ok(undefined);
		}
	};
	return { api, viewer };
}
