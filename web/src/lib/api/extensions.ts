// Extensions, as docs/api/extensions.md describes them. Written by hand from
// crates/kurogane-core/src/extensions.rs until the generated paths have them.
import { codeOf, failure, refusal, request, type Permission, type Result } from './panel.js';

export type Grant =
	| 'storage'
	| 'server.read'
	| 'console.write'
	| 'power'
	| 'players.read'
	| 'server.query'
	| 'server.votifier'
	| 'banners'
	| 'console.read'
	| 'image.write'
	| 'wipe'
	| 'git'
	| 'status'
	| 'servers.own';
export type ExtensionEvent = 'server.state' | 'server.crashed' | 'backup.finished';
export type SlotKind = 'console.below' | 'server.tab' | 'admin.page' | 'person.page';
export type SettingKind = 'text' | 'boolean' | 'number';

export interface ManifestSlot {
	slot: SlotKind;
	/** The path of an HTML file in the package. */
	page: string;
	title?: string | null;
	permission?: Permission | null;
}

export interface ManifestAction {
	id: string;
	title: string;
}

export interface ManifestSetting {
	key: string;
	label: string;
	kind: SettingKind;
	default: unknown;
}

export interface Manifest {
	api: number;
	id: string;
	name: string;
	version: string;
	description: string;
	author: string;
	licence: string;
	grants?: Grant[];
	events?: ExtensionEvent[];
	slots?: ManifestSlot[];
	actions?: ManifestAction[];
	settings?: ManifestSetting[];
	wipes?: ManifestWipe[];
}

/** Files that the panel removes when this is asked for. */
export interface ManifestWipe {
	id: string;
	title: string;
	/** The capability a server has to have. */
	capability: string;
	paths: string[];
}

export interface Extension {
	id: string;
	name: string;
	version: string;
	description: string;
	author: string;
	licence: string;
	grants: Grant[];
	slots: ManifestSlot[];
	actions: ManifestAction[];
	enabled: boolean;
	last_error: string | null;
	failed_at: string | null;
	settings: Record<string, unknown>;
	setting_fields: ManifestSetting[];
	/** SHA-256 of the package, as in the paths of its files. */
	hash: string;
	installed_at: string;
}

/** One that ships with the panel. */
export interface BundledExtension {
	id: string;
	name: string;
	version: string;
	description: string;
	installed_version: string | null;
}

export interface Extensions {
	safe_mode: boolean;
	installed: Extension[];
	bundled: BundledExtension[];
}

/** A package that was read and waits for an admin's approval. */
export interface Inspection {
	id: string;
	manifest: Manifest;
	hash: string;
	replaces: string | null;
	new_grants: Grant[];
}

/** A place on a server's pages that an extension fills. */
export interface ExtensionSlot {
	extension: string;
	name: string;
	slot: SlotKind;
	title: string | null;
	/** The whole path of the page for the frame. */
	page: string;
}

export interface ExtensionAction {
	/** The extension and the action, as the value of a schedule's step. */
	value: string;
	extension_name: string;
	title: string;
}

export interface ServerExtensions {
	items: ExtensionSlot[];
	actions: ExtensionAction[];
}

export const MAX_PACKAGE_BYTES = 8 * 1024 * 1024;

/** A module may wait 5 seconds for its turn and then run for 10. */
const CALL_MS = 20_000;
/** Reading or installing a package compiles its module. */
const PACKAGE_MS = 60_000;

const id = encodeURIComponent;
const one = (extension: string) => `/admin/extensions/${id(extension)}`;

/** The zip is sent as it is, which `request` does not do. */
async function inspect(file: Blob): Promise<Result<Inspection>> {
	let response: Response;
	let body: unknown;
	try {
		response = await fetch('/api/v1/admin/extensions/inspect', {
			method: 'POST',
			credentials: 'same-origin',
			headers: { accept: 'application/json', 'content-type': 'application/octet-stream' },
			body: file,
			signal: AbortSignal.timeout(PACKAGE_MS)
		});
		body = await response.json().catch(() => undefined);
	} catch {
		return failure(0, 'unreachable');
	}
	if (!response.ok) {
		return body === undefined
			? failure(response.status, codeOf(response.status))
			: refusal(response.status, body);
	}
	if (body === undefined) return failure(response.status, 'unavailable');
	return { ok: true, data: body as Inspection };
}

export const extensionsApi = {
	list: (signal?: AbortSignal) => request<Extensions>('GET', '/admin/extensions', { signal }),
	inspect,
	inspectBundled: (extension: string) =>
		request<Inspection>('POST', `/admin/extensions/bundled/${id(extension)}/inspect`, {
			timeoutMs: PACKAGE_MS
		}),
	install: (inspection: string, grants: Grant[]) =>
		request<Extension>('POST', '/admin/extensions', {
			body: { inspection, grants },
			timeoutMs: PACKAGE_MS
		}),
	update: (extension: string, body: { enabled?: boolean; settings?: Record<string, unknown> }) =>
		request<Extension>('PATCH', one(extension), { body }),
	remove: (extension: string) => request<void>('DELETE', one(extension)),
	ofServer: (serverId: string, signal?: AbortSignal) =>
		request<ServerExtensions>('GET', `/servers/${id(serverId)}/extensions`, { signal }),
	/** The `person.page` slots of the extensions that are on. */
	ofPerson: (signal?: AbortSignal) =>
		request<{ items: ExtensionSlot[] }>('GET', '/extensions', { signal }),
	/**
	 * `serverId` is left out on a page that is about no server: an admin's, or with `person` one
	 * for whoever is signed in.
	 */
	call: (extension: string, method: string, input: unknown, serverId?: string, person = false) =>
		request<{ result: unknown }>(
			'POST',
			serverId !== undefined
				? `/servers/${id(serverId)}/extensions/${id(extension)}/call`
				: person
					? `/extensions/${id(extension)}/call`
					: `${one(extension)}/call`,
			{ body: { method, input }, timeoutMs: CALL_MS }
		)
};
