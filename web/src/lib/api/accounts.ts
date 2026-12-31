// The account, user, member and audit log endpoints, as docs/api/accounts.md and
// docs/api/members.md describe them. Their paths are not in the generated schema yet, so the
// shapes are written out here from the contract and can move to the typed client later.
import { waitInWords } from '../auth/session.js';
import type { components } from './schema.js';
import type { SessionInfo, User } from './client.js';
import {
	everyPage,
	listServers,
	picture,
	request,
	type CountedPage,
	type Failure,
	type Permission,
	type Result,
	type Server
} from './panel.js';

export type SshKey = components['schemas']['SshKey'];
export type AddSshKey = components['schemas']['AddSshKey'];
export type ServerInvite = components['schemas']['ServerInvite'];

export interface Account {
	user: User;
	password_changed_at: string;
	two_factor: boolean;
	/** The rules ask it of this person, so it cannot be turned off. */
	two_factor_required: boolean;
	/** 0 while two-factor is off. */
	recovery_codes_left: number;
	email_confirmed: boolean;
	/** The new address that waits for its link. */
	email_pending: string | null;
}

export interface TwoFactorSetup {
	/** Base32, for typing in. */
	secret: string;
	otpauth_url: string;
	/** The same address as a QR code: rows of `0` and `1`, without a margin. */
	qr: string[];
}

/** Shown once. */
export interface RecoveryCodes {
	codes: string[];
}

export interface Session {
	id: string;
	/** The one that asks. */
	current: boolean;
	ip: string;
	user_agent: string;
	created_at: string;
	last_seen_at: string;
}

export type KeyScope = 'servers.create' | 'servers.resize';

export interface ApiKey {
	id: string;
	name: string;
	/** The first characters of the key. */
	prefix: string;
	permissions: Permission[];
	/** What it may do that is not on one server. */
	scopes: KeyScope[];
	/** Null for every server its owner may use. */
	server_ids: string[] | null;
	admin: boolean;
	/** Addresses or CIDR ranges it may be used from. Empty for anywhere. */
	allowed_ips: string[];
	created_at: string;
	expires_at: string | null;
	last_used_at: string | null;
}

export interface ApiKeyCreated {
	api_key: ApiKey;
	/** The whole key. Shown once. */
	key: string;
}

export interface CreateApiKey {
	/** The current password of whoever makes the key. */
	password: string;
	name: string;
	permissions: Permission[];
	scopes: KeyScope[];
	server_ids: string[] | null;
	admin: boolean;
	allowed_ips: string[];
	expires_at: string | null;
}

export type RequireTwoFactor = 'nobody' | 'admins' | 'everyone';

export interface SignInRules {
	require_two_factor: RequireTwoFactor;
	/** 1, 3 or 7. */
	invite_days: number;
}

/** A person, as admins see them. */
export interface UserEntry {
	user: User;
	email_confirmed: boolean;
	two_factor: boolean;
	/** Servers they own. */
	server_count: number;
	/** When one of their sessions was last used. Null when they have none. */
	last_active_at: string | null;
}

export interface Invite {
	id: string;
	email: string;
	is_admin: boolean;
	created_at: string;
	expires_at: string;
}

/** A one-time link. Shown once. */
export interface Link {
	/** Null when the link went out by email. */
	url: string | null;
	expires_at: string;
}

export interface InviteCreated {
	invite: Invite;
	link: Link;
}

/** Someone who may use a server. */
export interface Member {
	user_id: string;
	username: string;
	/** Null for everyone but admins. */
	email: string | null;
	avatar: string | null;
	is_owner: boolean;
	permissions: Permission[];
	/** Null for the owner. */
	added_at: string | null;
}

export type AuditCategory = 'sign_in' | 'admin' | 'key' | 'server';
export type ActivityArea = 'power' | 'files' | 'console' | 'settings' | 'data';
export type ActorKind = 'user' | 'api_key' | 'system' | 'node' | 'unknown';
export type TargetKind =
	| 'user'
	| 'invite'
	| 'api_key'
	| 'server'
	| 'node'
	| 'template'
	| 'settings'
	| 'backup_storage'
	| 'database_host'
	| 'mount'
	| 'ssh_key'
	| 'dns_credential'
	| 'shared_domain'
	| 'notification_target'
	| 'extension'
	| 'integration'
	| 'private_network';

export interface AuditActor {
	kind: ActorKind;
	id: string | null;
	/** As it was then. For an API key, its owner's. */
	name: string | null;
	api_key_name: string | null;
}

export interface AuditTarget {
	kind: TargetKind;
	id: string | null;
	/** As it was then. */
	name: string | null;
}

export interface AuditEntry {
	id: string;
	created_at: string;
	category: AuditCategory;
	area: ActivityArea | null;
	/** Such as `member.update`. */
	action: string;
	actor: AuditActor;
	target: AuditTarget | null;
	ip: string | null;
	details: Record<string, unknown>;
}

const BASE = '/api/v1';
const id = encodeURIComponent;

/** Says how long to wait, where the panel refused for asking too often. */
function paced<T>(result: Result<T>): Result<T> {
	if (result.ok || result.code !== 'rate_limited') return result;
	return {
		...result,
		message: `Too many attempts. Try again ${waitInWords(result.retryAfter ?? null)}.`
	};
}

const put = async <T>(method: string, path: string, body?: unknown) =>
	paced(await request<T>(method, path, { body }));

// Signing in with a link. The token is sent in the body, never in an address.

export const linksApi = {
	/** Who an invite is for. A link that does not work is `not_found`, whatever the reason. */
	invite: (token: string) =>
		put<{ email: string; expires_at: string }>('POST', '/auth/invite', { token }),
	acceptInvite: (token: string, username: string, password: string) =>
		put<SessionInfo>('POST', '/auth/invite/accept', { token, username, password }),
	reset: (token: string) =>
		put<{ username: string; expires_at: string }>('POST', '/auth/password-reset', { token }),
	/** Ends every session of the account and signs nobody in. */
	acceptReset: (token: string, password: string) =>
		put<void>('POST', '/auth/password-reset/accept', { token, password }),
	/** Which account a link confirms an address for. */
	confirmation: (token: string) =>
		put<{ username: string; email: string; expires_at: string }>('POST', '/auth/email', {
			token
		}),
	/** Makes the address the account's, confirmed. Signs nobody in. */
	confirmEmail: (token: string) => put<void>('POST', '/auth/email/confirm', { token })
};

export type LinksApi = typeof linksApi;

// The signed-in person's own account. Where a body has `password`, it is the current one.

export const accountApi = {
	account: (signal?: AbortSignal) => request<Account>('GET', '/account', { signal }),
	/** A square PNG of at most 512 by 512 pixels. */
	setAvatar: (file: Blob) => picture<User>('/account/avatar', file),
	removeAvatar: () => picture<User>('/account/avatar'),
	/** Ends every other session of the account. */
	changePassword: (password: string, newPassword: string) =>
		put<void>('PUT', '/account/password', { password, new_password: newPassword }),
	/** Nothing changes until the link sent to the new address is used. */
	changeEmail: (email: string, password: string) =>
		put<void>('PUT', '/account/email', { email, password }),
	/** Sends a link that confirms the address the account has. */
	sendEmailLink: () => put<void>('POST', '/account/email/confirm'),
	/** Voids the link that is out. */
	withdrawEmail: () => request<void>('DELETE', '/account/email/pending'),
	/** Nothing changes until `enableTwoFactor` gets a right code. */
	setupTwoFactor: (password: string) =>
		put<TwoFactorSetup>('POST', '/account/two-factor/setup', { password }),
	enableTwoFactor: (code: string) =>
		put<RecoveryCodes>('POST', '/account/two-factor/enable', { code }),
	/** New codes replace the old. */
	newRecoveryCodes: (password: string) =>
		put<RecoveryCodes>('POST', '/account/two-factor/recovery-codes', { password }),
	disableTwoFactor: (password: string) =>
		put<void>('POST', '/account/two-factor/disable', { password }),
	sessions: (signal?: AbortSignal) => request<Session[]>('GET', '/account/sessions', { signal }),
	/** Ends all but this one. */
	endOtherSessions: () => request<void>('DELETE', '/account/sessions'),
	endSession: (sessionId: string) => request<void>('DELETE', `/account/sessions/${id(sessionId)}`),
	apiKeys: (signal?: AbortSignal) => request<ApiKey[]>('GET', '/account/api-keys', { signal }),
	createApiKey: (body: CreateApiKey) => put<ApiKeyCreated>('POST', '/account/api-keys', body),
	revokeApiKey: (keyId: string) => request<void>('DELETE', `/account/api-keys/${id(keyId)}`),
	/** The servers a key can be narrowed to. */
	servers: (signal?: AbortSignal): Promise<Result<Pick<Server, 'id' | 'name'>[]>> =>
		listServers(signal).then((result) =>
			result.ok ? { ok: true, data: result.data.items } : result
		)
};

export type AccountApi = typeof accountApi;
/** The part of it that setting two-factor up needs. */
export type TwoFactorSetupApi = Pick<AccountApi, 'setupTwoFactor' | 'enableTwoFactor'>;

// People and invites, for admins only. Anyone else gets `not_found`.

export const usersApi = {
	users: (signal?: AbortSignal) => everyPage<UserEntry>('/admin/users', signal),
	/** The invites that still work. */
	invites: (signal?: AbortSignal) => request<Invite[]>('GET', '/admin/invites', { signal }),
	setAdmin: (userId: string, isAdmin: boolean) =>
		request<UserEntry>('PATCH', `/admin/users/${id(userId)}`, { body: { is_admin: isAdmin } }),
	/** It changes at once and is unconfirmed then. */
	setEmail: (userId: string, email: string) =>
		request<UserEntry>('PATCH', `/admin/users/${id(userId)}`, { body: { email } }),
	/** Refused for the last admin and for someone who owns servers. */
	remove: (userId: string) => request<void>('DELETE', `/admin/users/${id(userId)}`),
	/** A link that works for a day. An earlier one is void. With `send` it goes out by email. */
	resetLink: (userId: string, send?: boolean) =>
		request<Link>('POST', `/admin/users/${id(userId)}/password-reset`, {
			body: send ? { send } : undefined
		}),
	/** For a lost phone. It also ends their sessions. */
	removeTwoFactor: (userId: string) =>
		request<void>('DELETE', `/admin/users/${id(userId)}/two-factor`),
	endSessions: (userId: string) => request<void>('DELETE', `/admin/users/${id(userId)}/sessions`),
	/** A second invite for the same address replaces the first. */
	invite: (email: string, isAdmin: boolean, send?: boolean) =>
		request<InviteCreated>('POST', '/admin/invites', {
			body: { email, is_admin: isAdmin, send }
		}),
	withdrawInvite: (inviteId: string) => request<void>('DELETE', `/admin/invites/${id(inviteId)}`),
	rules: (signal?: AbortSignal) => request<SignInRules>('GET', '/admin/sign-in-rules', { signal }),
	setRules: (rules: SignInRules) =>
		request<SignInRules>('PUT', '/admin/sign-in-rules', { body: rules })
};

export type UsersApi = typeof usersApi;

// The people a server is shared with.

export function membersApi(serverId: string) {
	const base = `/servers/${id(serverId)}/members`;
	return {
		/** The owner comes first. */
		list: (signal?: AbortSignal) => request<Member[]>('GET', base, { signal }),
		/** `login` is an exact username or email address of someone who has an account. */
		add: (login: string, permissions: Permission[]) =>
			put<Member>('POST', base, { login, permissions }),
		/** Replaces the whole list. */
		update: (userId: string, permissions: Permission[]) =>
			request<Member>('PATCH', `${base}/${id(userId)}`, { body: { permissions } }),
		/** Also how a member leaves. */
		remove: (userId: string) => request<void>('DELETE', `${base}/${id(userId)}`)
	};
}

export type MembersApi = ReturnType<typeof membersApi>;

// Invites of a server by email address, when the panel can send email.

export function memberInvitesApi(serverId: string) {
	const base = `/servers/${id(serverId)}/member-invites`;
	return {
		list: (signal?: AbortSignal) => request<ServerInvite[]>('GET', base, { signal }),
		/** Whether the address had an account and was added at once is not said. */
		create: (email: string, permissions: Permission[]) =>
			put<void>('POST', base, { email, permissions }),
		withdraw: (inviteId: string) => request<void>('DELETE', `${base}/${id(inviteId)}`)
	};
}

export type MemberInvitesApi = ReturnType<typeof memberInvitesApi>;

// The signed-in person's SSH keys, for SFTP.

export const sshKeysApi = {
	list: (signal?: AbortSignal) => request<SshKey[]>('GET', '/account/ssh-keys', { signal }),
	add: (body: AddSshKey) => put<SshKey>('POST', '/account/ssh-keys', body),
	remove: (keyId: string) => request<void>('DELETE', `/account/ssh-keys/${id(keyId)}`)
};

export type SshKeysApi = typeof sshKeysApi;

// The record of what people did: all of it for admins, and one server's for those who may read it.

export interface AuditQuery {
	/** A category of the audit log, or an area of a server's activity. */
	category?: string;
	/** Part of a name, action, target or address. */
	q?: string;
	cursor?: string;
}

export const AUDIT_PAGE = 50;
export const AUDIT_QUERY_MAX = 100;

function log(path: string) {
	return {
		/** Newest first. */
		page: ({ category, q, cursor }: AuditQuery, signal?: AbortSignal) =>
			request<CountedPage<AuditEntry>>('GET', path, {
				query: { limit: AUDIT_PAGE, category, q: q || undefined, cursor },
				signal
			}),
		/** Where the same entries are downloaded as CSV. */
		exportHref: ({ category, q }: AuditQuery) => {
			const query = new URLSearchParams();
			if (category) query.set('category', category);
			if (q) query.set('q', q);
			return `${BASE}${path}/export${query.size > 0 ? `?${query}` : ''}`;
		}
	};
}

export const auditLogApi = log('/admin/audit-log');
export const activityApi = (serverId: string) => log(`/servers/${id(serverId)}/activity`);

/** What the signed-in person did. It takes no filters and has no export. */
export const accountActivityApi = log('/account/activity');

export type AuditApi = typeof auditLogApi;

/**
 * The same calls, with `onFailure` told of every refusal before the caller gets it. A page
 * uses it to notice that the session ended, whichever of its calls finds out.
 */
export function watching<T extends object>(api: T, onFailure: (failure: Failure) => void): T {
	const watched: Record<string, unknown> = {};
	for (const [name, call] of Object.entries(api)) {
		watched[name] =
			typeof call !== 'function'
				? call
				: (...args: unknown[]) => {
						const answer: unknown = call(...args);
						if (answer instanceof Promise) {
							void answer.then((result: Result<unknown>) => {
								if (result && result.ok === false) onFailure(result);
							});
						}
						return answer;
					};
	}
	return watched as T;
}

export type { Failure, Permission, Result };
