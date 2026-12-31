// Every call the app makes to the node, template, server, startup and job endpoints, as
// docs/api/servers.md and docs/api/templates.md describe them. The template and startup
// calls go through the typed client and its generated paths. The older ones are still
// written out here by hand, in one place, and can move to the typed client too.
import { api } from './client.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type Allocation = Schemas['Allocation'];
export type ConsoleLine = Schemas['ConsoleLine'];
export type CreateAllocations = Schemas['CreateAllocations'];
export type CreateNode = Schemas['CreateNode'];
export type CreateServer = Schemas['CreateServer'];
export type CreateTemplate = Schemas['CreateTemplate'];
export type EggImport = Schemas['EggImport'];
export type Enrollment = Schemas['Enrollment'];
export type ErrorCode = Schemas['ErrorCode'];
export type ImportItem = Schemas['ImportItem'];
export type ImportOutcome = Schemas['ImportOutcome'];
export type Job = Schemas['Job'];
export type Limits = Schemas['Limits'];
export type Mount = Schemas['Mount'];
export type Node = Schemas['Node'];
export type NodeCreated = Schemas['NodeCreated'];
export type NodeState = Schemas['NodeState'];
export type Permission = Schemas['Permission'];
export type Port = Schemas['Port'];
export type PortList = Schemas['PortList'];
export type BulkRequest = Schemas['BulkRequest'];
export type BulkResult = Schemas['BulkResult'];
export type PowerAction = Schemas['PowerAction'];
export type Server = Schemas['Server'];
export type ServerCreated = Schemas['ServerCreated'];
export type ServerState = Schemas['ServerState'];
export type ServerStats = Schemas['ServerStats'];
export type ServerStatus = Schemas['ServerStatus'];
export type SocketCommand = Schemas['SocketCommand'];
export type SocketMessage = Schemas['SocketMessage'];
export type Startup = Schemas['Startup'];
export type StartupVariable = Schemas['StartupVariable'];
export type Template = Schemas['Template'];
export type TemplateDetails = Schemas['TemplateDetails'];
export type TemplateGroup = Schemas['TemplateGroup'];
export type TemplateImage = Schemas['TemplateImage'];
export type TemplateSource = Schemas['TemplateSource'];
export type TemplateVariable = Schemas['TemplateVariable'];
export type UpdateServer = Schemas['UpdateServer'];
export type UpdateStartup = Schemas['UpdateStartup'];
export type UpdateTemplate = Schemas['UpdateTemplate'];
export type UpgradeServer = Schemas['UpgradeServer'];
export type VariableRules = Schemas['VariableRules'];

export interface Page<T> {
	items: T[];
	next_cursor: string | null;
}

/** A page of a list that also says how long the list is. */
export interface CountedPage<T> extends Page<T> {
	/** How many match. Null above 10,000. */
	total: number | null;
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
	/** The `Retry-After` header of a refusal for asking too often. */
	retryAfter?: string | null;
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
	template_in_use: 'Servers still use this template.',
	payload_too_large: 'That is larger than the panel accepts.',
	rate_limited: 'Too many requests. Try again in a moment.',
	storage_in_use: 'Backups are stored there, or a server is set to use it.',
	host_in_use: 'That host still has databases.',
	backup_limit: 'The server has as many backups as it may, and all of them are locked.',
	database_limit: 'The server has as many databases as it may.',
	domain_limit: 'The server has as many names as it may.',
	port_limit: 'The server has as many extra ports as it may.',
	mount_in_use: 'Servers still use that mount.',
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

interface Options {
	body?: unknown;
	query?: Record<string, string | number | undefined>;
	headers?: Record<string, string>;
	/** Gives up when the caller no longer wants the answer. */
	signal?: AbortSignal;
	/** For a call that makes the panel wait for another machine before it answers. */
	timeoutMs?: number;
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

	const timeout = AbortSignal.timeout(options.timeoutMs ?? TIMEOUT_MS);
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

	const refused = refusal(response.status, body);
	if (response.status === 429) refused.retryAfter = response.headers.get('Retry-After');
	return refused;
}

/** Sends a PNG, or without one removes it, and reads what the panel answers. */
export async function picture<T>(path: string, body?: Blob): Promise<Result<T>> {
	try {
		const response = await fetch(`${BASE}${path}`, {
			method: body ? 'PUT' : 'DELETE',
			credentials: 'same-origin',
			headers: body && { 'content-type': 'image/png' },
			body,
			signal: AbortSignal.timeout(60_000)
		});
		const answer: unknown = await response.json().catch(() => undefined);
		if (!response.ok) return refusal(response.status, answer);
		return answer ? { ok: true, data: answer as T } : failure(200, 'unavailable');
	} catch {
		return failure(0, 'unreachable');
	}
}

let setupRequired: (() => void) | undefined;

/**
 * Names what happens when the panel refuses a request because two-factor has to be set up
 * first. Any request can be refused so, which is why it is heard in one place.
 */
export function onSetupRequired(handler: (() => void) | undefined): void {
	setupRequired = handler;
}

/** A refusal, from the body of its answer. */
export function refusal(status: number, body: unknown): Failure {
	if (!isProblem(body)) return failure(status, codeOf(status));
	if (body.code === 'two_factor_setup_required') setupRequired?.();
	const failed = failure(status, body.code, body.detail);
	for (const { field, message } of body.errors ?? []) failed.fields[field] ??= message;
	return failed;
}

/** One call of the typed client, with a time limit, as a result. */
export async function send<T>(
	call: (signal: AbortSignal) => Promise<{ data?: T; error?: unknown; response: Response }>,
	cancelled?: AbortSignal
): Promise<Result<T>> {
	const timeout = AbortSignal.timeout(TIMEOUT_MS);
	try {
		const { data, error, response } = await call(
			cancelled ? AbortSignal.any([timeout, cancelled]) : timeout
		);
		if (!response.ok) return refusal(response.status, error);
		return { ok: true, data: data as T };
	} catch (error) {
		// An answer that is not the panel's, such as the app's own page from a proxy.
		if (error instanceof SyntaxError) return failure(200, 'unavailable');
		return failure(0, 'unreachable');
	}
}

/** Every page of a list. `more` is true when the walk stopped before the list ended. */
export function everyPage<T>(path: string, signal?: AbortSignal) {
	return walk<T>((cursor) =>
		request<Page<T>>('GET', path, { query: { limit: PAGE_SIZE, cursor }, signal })
	);
}

/** The same, for a list whose pages are asked for in some other way. */
export async function walk<T>(
	fetchPage: (cursor: string | undefined) => Promise<Result<Page<T>>>
): Promise<Result<{ items: T[]; more: boolean }>> {
	const items: T[] = [];
	const seen = new Set<string>();
	let cursor: string | undefined;

	for (let pages = 0; pages < MAX_PAGES; pages++) {
		const page = await fetchPage(cursor);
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

export function listServers(signal?: AbortSignal, tag?: string) {
	return walk<Server>((cursor) =>
		request<Page<Server>>('GET', '/servers', {
			query: { limit: PAGE_SIZE, cursor, tag: tag || undefined },
			signal
		})
	);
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

/** One action on several servers, answered for each in the order they were named. */
export function bulkServers(body: Schemas['BulkRequest']) {
	// The panel asks the nodes eight at a time.
	return request<Schemas['BulkResult'][]>('POST', '/servers/bulk', { body, timeoutMs: 120_000 });
}

/** `name` must be the server's name, typed by the person who asks. */
export function reinstallServer(serverId: string, name: string) {
	return request<{ job: Job }>('POST', `/servers/${id(serverId)}/reinstall`, { body: { name } });
}

export function getJob(jobId: string, signal?: AbortSignal) {
	return request<Job>('GET', `/jobs/${id(jobId)}`, { signal });
}

// Startup. What is changed is stored at once and applies when the server next starts.

export function getStartup(serverId: string, signal?: AbortSignal): Promise<Result<Startup>> {
	return send(
		(signal) =>
			api.GET('/api/v1/servers/{id}/startup', { params: { path: { id: serverId } }, signal }),
		signal
	);
}

/** What the body leaves out stays as it is. `command` is for admins. */
export function updateStartup(serverId: string, body: UpdateStartup): Promise<Result<Startup>> {
	return send((signal) =>
		api.PATCH('/api/v1/servers/{id}/startup', {
			params: { path: { id: serverId } },
			body,
			signal
		})
	);
}

/** Moves a server to the latest version of its template. For admins. */
export function upgradeServer(serverId: string, body: UpgradeServer): Promise<Result<Startup>> {
	return send((signal) =>
		api.POST('/api/v1/servers/{id}/upgrade', {
			params: { path: { id: serverId } },
			body,
			signal
		})
	);
}

/** The address of a server's console socket. `after` resumes after that line. */
export function consoleSocketUrl(serverId: string, after?: number): string {
	const scheme = location.protocol === 'https:' ? 'wss:' : 'ws:';
	const resume = after === undefined ? '' : `?after=${after}`;
	return `${scheme}//${location.host}${BASE}/servers/${id(serverId)}/ws${resume}`;
}

// Templates and nodes, for admins only. Anyone else gets `not_found`.

export function listTemplates(signal?: AbortSignal) {
	return walk<Template>((cursor) =>
		send(
			(signal) =>
				api.GET('/api/v1/admin/templates', {
					params: { query: { limit: PAGE_SIZE, cursor } },
					signal
				}),
			signal
		)
	);
}

/** One version of a template with its YAML. An ID names a version, also an older one. */
export function getTemplate(
	templateId: string,
	signal?: AbortSignal
): Promise<Result<TemplateDetails>> {
	return send(
		(signal) =>
			api.GET('/api/v1/admin/templates/{id}', { params: { path: { id: templateId } }, signal }),
		signal
	);
}

export function createTemplate(body: CreateTemplate): Promise<Result<TemplateDetails>> {
	return send((signal) => api.POST('/api/v1/admin/templates', { body, signal }));
}

/** Adds the next version. `templateId` has to name the latest one, or it is a conflict. */
export function updateTemplate(
	templateId: string,
	body: UpdateTemplate
): Promise<Result<TemplateDetails>> {
	return send((signal) =>
		api.PUT('/api/v1/admin/templates/{id}', {
			params: { path: { id: templateId } },
			body,
			signal
		})
	);
}

/** Deletes every version. Refused while servers use the template. */
export function deleteTemplate(templateId: string): Promise<Result<void>> {
	return send<void>((signal) =>
		api.DELETE('/api/v1/admin/templates/{id}', { params: { path: { id: templateId } }, signal })
	);
}

export function listTemplateGroups(signal?: AbortSignal): Promise<Result<TemplateGroup[]>> {
	return send((signal) => api.GET('/api/v1/admin/template-groups', { signal }), signal);
}

export function createTemplateGroup(name: string): Promise<Result<TemplateGroup>> {
	return send((signal) => api.POST('/api/v1/admin/template-groups', { body: { name }, signal }));
}

export function renameTemplateGroup(groupId: string, name: string): Promise<Result<TemplateGroup>> {
	return send((signal) =>
		api.PATCH('/api/v1/admin/template-groups/{id}', {
			params: { path: { id: groupId } },
			body: { name },
			signal
		})
	);
}

/** `ids` is every group once. */
export function orderTemplateGroups(ids: string[]): Promise<Result<void>> {
	return send<void>((signal) =>
		api.PUT('/api/v1/admin/template-groups/order', { body: { ids }, signal })
	);
}

/** Its templates stay, in no group. */
export function deleteTemplateGroup(groupId: string): Promise<Result<void>> {
	return send<void>((signal) =>
		api.DELETE('/api/v1/admin/template-groups/{id}', {
			params: { path: { id: groupId } },
			signal
		})
	);
}

export function setTemplateGroup(
	templateId: string,
	groupId: string | null
): Promise<Result<void>> {
	return send<void>((signal) =>
		api.PUT('/api/v1/admin/templates/{id}/group', {
			params: { path: { id: templateId } },
			body: { group_id: groupId },
			signal
		})
	);
}

/** What an egg becomes, and a report of it. Nothing is stored. */
export function importEgg(egg: string): Promise<Result<EggImport>> {
	return send((signal) =>
		api.POST('/api/v1/admin/templates/import-egg', { body: { egg }, signal })
	);
}

export type Overview = Schemas['Overview'];

export function getOverview(signal?: AbortSignal) {
	return request<Overview>('GET', '/admin/overview', { signal });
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

/** What is left out of `body` stays as it is. */
export function updateNode(nodeId: string, body: Schemas['UpdateNode']) {
	return request<Node>('PATCH', `/admin/nodes/${id(nodeId)}`, { body });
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
