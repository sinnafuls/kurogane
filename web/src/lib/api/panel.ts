// Every call the app makes to the node, template, server and job endpoints, as
// docs/api/servers.md describes them. The generated schema has the types of these endpoints
// but not yet their paths, so the requests are written out here, in one place, and can move
// to the typed client once the paths are generated.
import type { components } from './schema';

type Schemas = components['schemas'];

export type Allocation = Schemas['Allocation'];
export type ConsoleLine = Schemas['ConsoleLine'];
export type CreateAllocations = Schemas['CreateAllocations'];
export type CreateNode = Schemas['CreateNode'];
export type CreateServer = Schemas['CreateServer'];
export type Enrollment = Schemas['Enrollment'];
export type ErrorCode = Schemas['ErrorCode'];
export type Job = Schemas['Job'];
export type Limits = Schemas['Limits'];
export type Node = Schemas['Node'];
export type NodeCreated = Schemas['NodeCreated'];
export type NodeState = Schemas['NodeState'];
export type Permission = Schemas['Permission'];
export type PowerAction = Schemas['PowerAction'];
export type Server = Schemas['Server'];
export type ServerCreated = Schemas['ServerCreated'];
export type ServerState = Schemas['ServerState'];
export type ServerStats = Schemas['ServerStats'];
export type ServerStatus = Schemas['ServerStatus'];
export type SocketCommand = Schemas['SocketCommand'];
export type SocketMessage = Schemas['SocketMessage'];
export type Template = Schemas['Template'];
export type TemplateVariable = Schemas['TemplateVariable'];
export type VariableRules = Schemas['VariableRules'];

export interface Page<T> {
	items: T[];
	next_cursor: string | null;
}

export interface Failure {
	ok: false;
	/** The HTTP status, or 0 when the panel could not be reached. */
	status: number;
	code: ErrorCode | 'unreachable';
	/** A sentence that can be shown as it is. */
	message: string;
	/** Messages by the name of the field in the request body. */
	fields: Record<string, string>;
}

export type Result<T> = { ok: true; data: T } | Failure;

// A panel that accepts the connection and never answers counts as unreachable.
const TIMEOUT_MS = 10_000;
const BASE = '/api/v1';
const PAGE_SIZE = 100;
/** Where walking a list stops, so a panel that never ends a list cannot hold the page. */
const MAX_PAGES = 100;

const fallback: Partial<Record<Failure['code'], string>> = {
	unreachable: 'Cannot reach the panel. Check your connection and try again.',
	unauthenticated: 'Your session has ended. Sign in again.',
	not_found: 'That no longer exists, or you do not have access to it.',
	forbidden: 'You are not allowed to do that.',
	conflict: 'That cannot be done right now. Try again in a moment.',
	node_offline: 'The node is offline, so nothing can be done with its servers.',
	rate_limited: 'Too many requests. Try again in a moment.',
	file_exists: 'Something with that name is already there.',
	file_changed: 'The file has changed since it was opened.',
	disk_full: 'The server has reached its disk limit. Delete something and try again.',
	validation_failed: 'Check the fields and try again.',
	unavailable: 'The panel ran into a problem. Try again in a moment.',
	internal: 'The panel ran into a problem. Try again in a moment.'
};

export function failure(status: number, code: Failure['code'], detail?: string): Failure {
	const message = detail || fallback[code] || 'The panel refused the request.';
	return { ok: false, status, code, message, fields: {} };
}

/** The code for an error answer that is not a problem document, such as a proxy's page. */
export function codeOf(status: number): Failure['code'] {
	if (status === 401) return 'unauthenticated';
	if (status === 403) return 'forbidden';
	if (status === 404) return 'not_found';
	if (status === 409) return 'conflict';
	if (status === 422) return 'validation_failed';
	if (status === 429) return 'rate_limited';
	return status >= 500 ? 'unavailable' : 'bad_request';
}

export function isProblem(value: unknown): value is Schemas['Problem'] {
	return (
		typeof value === 'object' &&
		value !== null &&
		typeof (value as { code?: unknown }).code === 'string'
	);
}

export interface Options {
	body?: unknown;
	query?: Record<string, string | number | undefined>;
	headers?: Record<string, string>;
	/** Gives up when the caller no longer wants the answer. */
	signal?: AbortSignal;
}

export async function request<T>(
	method: string,
	path: string,
	options: Options = {}
): Promise<Result<T>> {
	const query = new URLSearchParams();
	for (const [name, value] of Object.entries(options.query ?? {})) {
		if (value !== undefined) query.set(name, String(value));
	}
	const search = query.size > 0 ? `?${query}` : '';

	const headers: Record<string, string> = { accept: 'application/json', ...options.headers };
	if (options.body !== undefined) headers['content-type'] = 'application/json';

	const timeout = AbortSignal.timeout(TIMEOUT_MS);
	let response: Response;
	let text: string;
	try {
		response = await fetch(`${BASE}${path}${search}`, {
			method,
			credentials: 'same-origin',
			headers,
			body: options.body === undefined ? undefined : JSON.stringify(options.body),
			signal: options.signal ? AbortSignal.any([timeout, options.signal]) : timeout
		});
		text = await response.text();
	} catch {
		return failure(0, 'unreachable');
	}

	let body: unknown;
	try {
		body = text === '' ? undefined : JSON.parse(text);
	} catch {
		body = undefined;
	}

	if (response.ok) {
		// An answer that is not the panel's, such as the app's own page from a proxy.
		if (text !== '' && body === undefined) return failure(response.status, 'unavailable');
		return { ok: true, data: body as T };
	}

	if (!isProblem(body)) return failure(response.status, codeOf(response.status));

	const failed = failure(response.status, body.code, body.detail);
	for (const { field, message } of body.errors ?? []) failed.fields[field] ??= message;
	return failed;
}

/** Every page of a list. `more` is true when the walk stopped before the list ended. */
async function everyPage<T>(
	path: string,
	signal?: AbortSignal
): Promise<Result<{ items: T[]; more: boolean }>> {
	const items: T[] = [];
	const seen = new Set<string>();
	let cursor: string | undefined;

	for (let pages = 0; pages < MAX_PAGES; pages++) {
		const page = await request<Page<T>>('GET', path, {
			query: { limit: PAGE_SIZE, cursor },
			signal
		});
		if (!page.ok) return page;
		items.push(...page.data.items);
		const next = page.data.next_cursor;
		if (next === null) return { ok: true, data: { items, more: false } };
		// A cursor that comes back again would go round for ever.
		if (seen.has(next)) break;
		seen.add(next);
		cursor = next;
	}
	return { ok: true, data: { items, more: true } };
}

const id = encodeURIComponent;

// Servers

export function listServers(signal?: AbortSignal) {
	return everyPage<Server>('/servers', signal);
}

export function getServer(serverId: string, signal?: AbortSignal) {
	return request<Server>('GET', `/servers/${id(serverId)}`, { signal });
}

/** The same key with the same body creates nothing new, so a retry is safe. */
export function createServer(body: CreateServer, idempotencyKey: string) {
	return request<ServerCreated>('POST', '/servers', {
		body,
		headers: { 'idempotency-key': idempotencyKey }
	});
}

export function powerServer(serverId: string, action: PowerAction) {
	return request<void>('POST', `/servers/${id(serverId)}/power`, { body: { action } });
}

/** `name` must be the server's name, typed by the person who asks. */
export function reinstallServer(serverId: string, name: string) {
	return request<{ job: Job }>('POST', `/servers/${id(serverId)}/reinstall`, { body: { name } });
}

export function getJob(jobId: string, signal?: AbortSignal) {
	return request<Job>('GET', `/jobs/${id(jobId)}`, { signal });
}

/** The address of a server's console socket. `after` resumes after that line. */
export function consoleSocketUrl(serverId: string, after?: number): string {
	const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
	const resume = after === undefined ? '' : `?after=${after}`;
	return `${scheme}//${location.host}${BASE}/servers/${id(serverId)}/ws${resume}`;
}

// Templates and nodes, for admins only. Anyone else gets `not_found`.

export function listTemplates(signal?: AbortSignal) {
	return everyPage<Template>('/admin/templates', signal);
}

export function listNodes(signal?: AbortSignal) {
	return everyPage<Node>('/admin/nodes', signal);
}

export function getNode(nodeId: string, signal?: AbortSignal) {
	return request<Node>('GET', `/admin/nodes/${id(nodeId)}`, { signal });
}

export function createNode(body: CreateNode) {
	return request<NodeCreated>('POST', '/admin/nodes', { body });
}

export function deleteNode(nodeId: string) {
	return request<void>('DELETE', `/admin/nodes/${id(nodeId)}`);
}

/** A new token for a node that is not enrolled. It replaces any token still open. */
export function createEnrollment(nodeId: string) {
	return request<Enrollment>('POST', `/admin/nodes/${id(nodeId)}/enrollment`);
}

export function revokeNode(nodeId: string) {
	return request<void>('POST', `/admin/nodes/${id(nodeId)}/revoke`);
}

export function listAllocations(nodeId: string, signal?: AbortSignal) {
	return everyPage<Allocation>(`/admin/nodes/${id(nodeId)}/allocations`, signal);
}

export function createAllocations(nodeId: string, body: CreateAllocations) {
	return request<void>('POST', `/admin/nodes/${id(nodeId)}/allocations`, { body });
}
