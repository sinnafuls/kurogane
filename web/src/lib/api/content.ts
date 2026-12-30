// Mods, plugins and modpacks of one server, as docs/api/content.md describes them.
import { failure, refusal, request, type Result } from './panel.js';
import type { Change } from './changes.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type ContentItem = Schemas['ContentItem'];
export type ContentSearch = Schemas['ContentSearch'];
export type ContentVersion = Schemas['ContentVersion'];
export type CurrentPack = Schemas['CurrentPack'];
export type InstalledContent = Schemas['InstalledContent'];
export type InstalledItem = Schemas['InstalledItem'];
export type InstallPlan = Schemas['InstallPlan'];
export type Loader = Schemas['Loader'];
export type Pack = Schemas['Pack'];
export type Source = Schemas['Source'];
export type WantedContent = Schemas['WantedContent'];

/** What the server runs, where its settings do not tell and someone has said it. */
export interface Fit {
	loader?: string;
	version?: string;
}

/** The panel asks the sources and the node before it answers these. */
const SLOW = 120_000;

const id = encodeURIComponent;
const server = (serverId: string) => `/servers/${id(serverId)}`;
const content = (serverId: string) => `${server(serverId)}/content`;
const packs = (serverId: string) => `${server(serverId)}/modpacks`;
const query = (fit: Fit) => ({ loader: fit.loader, version: fit.version });

export const listContent = (serverId: string, fit: Fit, signal?: AbortSignal) =>
	request<InstalledContent>('GET', content(serverId), {
		query: query(fit),
		signal,
		timeoutMs: SLOW
	});

export const searchContent = (serverId: string, fit: Fit, q: string, page: number) =>
	request<ContentSearch>('GET', `${content(serverId)}/search`, {
		query: { ...query(fit), q, page },
		timeoutMs: SLOW
	});

export const contentVersions = (
	serverId: string,
	fit: Fit,
	source: Source,
	projectId: string,
	signal?: AbortSignal
) =>
	request<ContentVersion[]>(
		'GET',
		`${content(serverId)}/projects/${source}/${id(projectId)}/versions`,
		{ query: query(fit), signal, timeoutMs: SLOW }
	);

export const planContent = (
	serverId: string,
	fit: Fit,
	items: WantedContent[],
	signal?: AbortSignal
) =>
	request<InstallPlan>('POST', `${content(serverId)}/plan`, {
		query: query(fit),
		body: { items },
		signal,
		timeoutMs: SLOW
	});

/** A change when something is replaced, else what was added. */
export const installContent = (serverId: string, fit: Fit, items: WantedContent[]) =>
	request<Change | InstalledItem[]>('POST', `${content(serverId)}/install`, {
		query: query(fit),
		body: { items },
		timeoutMs: SLOW
	});

/** Null updates all that are not pinned. */
export const updateContent = (serverId: string, fit: Fit, ids: string[] | null) =>
	request<Change>('POST', `${content(serverId)}/update`, {
		query: query(fit),
		body: { ids },
		timeoutMs: SLOW
	});

export const patchContent = (
	serverId: string,
	item: string,
	body: { enabled?: boolean; pinned?: boolean }
) => request<InstalledItem>('PATCH', `${content(serverId)}/${id(item)}`, { body, timeoutMs: SLOW });

export const removeContent = (serverId: string, item: string) =>
	request<void>('DELETE', `${content(serverId)}/${id(item)}`, { timeoutMs: SLOW });

/** The panel loads a source's icons, so that the browser talks to no other site. */
export const iconUrl = (serverId: string, url: string) =>
	`/api/v1${content(serverId)}/icon?${new URLSearchParams({ url })}`;

export const searchPacks = (serverId: string, q: string, source: Source | '', page: number) =>
	request<ContentSearch>('GET', `${packs(serverId)}/search`, {
		query: { q, source: source || undefined, page },
		timeoutMs: SLOW
	});

export const getPack = (
	serverId: string,
	source: Source,
	projectId: string,
	version?: string,
	signal?: AbortSignal
) =>
	request<Pack>('GET', `${packs(serverId)}/${source}/${id(projectId)}`, {
		query: { version },
		signal,
		timeoutMs: SLOW
	});

export const currentPack = (serverId: string, signal?: AbortSignal) =>
	request<CurrentPack | null>('GET', `${packs(serverId)}/current`, { signal, timeoutMs: SLOW });

export const installPack = (serverId: string, body: Schemas['InstallPack']) =>
	request<Change>('POST', packs(serverId), { body, timeoutMs: SLOW });

export const installUploadedPack = (serverId: string, body: Schemas['UploadPack']) =>
	request<Change>('POST', `${packs(serverId)}/upload`, { body, timeoutMs: SLOW });

/** A file that its author lets nobody else download, sent as it is. */
export async function bringFile(
	serverId: string,
	changeId: string,
	name: string,
	file: Blob
): Promise<Result<Change>> {
	const url = `/api/v1${server(serverId)}/changes/${id(changeId)}/files?${new URLSearchParams({ name })}`;
	let response: Response;
	let body: unknown;
	try {
		response = await fetch(url, {
			method: 'PUT',
			credentials: 'same-origin',
			headers: { 'content-type': 'application/octet-stream' },
			body: file
		});
		body = await response.json().catch(() => undefined);
	} catch {
		return failure(0, 'unreachable');
	}
	if (!response.ok) return refusal(response.status, body);
	if (body === undefined) return failure(response.status, 'unavailable');
	return { ok: true, data: body as Change };
}
