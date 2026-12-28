// The files and SFTP calls of docs/api/files.md. The generated schema has their types but not yet
// their paths, so the requests are written out here, as in panel.ts.
import {
	codeOf,
	failure,
	getJob,
	isProblem,
	request,
	type Failure,
	type Job,
	type Result
} from './panel.js';

// Mirrors crates/kurogane-core/src/files.rs. The generated schema does not have these types yet.
export type FileKind = 'file' | 'directory' | 'symlink' | 'other';

export interface FileEntry {
	name: string;
	kind: FileKind;
	/** Of a link, what it leads to inside the server. */
	target_kind: FileKind | null;
	size_bytes: number;
	modified_at: string;
}

export interface Directory {
	path: string;
	entries: FileEntry[];
	truncated: boolean;
}

export interface SftpDetails {
	host: string;
	port: number | null;
	username: string;
	host_key_fingerprint: string | null;
	password_created_at: string | null;
}

export interface SftpPassword {
	password: string;
}

export interface Content {
	bytes: Uint8Array;
	/** Sent back as If-Match, so that a save replaces only this version. */
	etag: string | null;
}

/** A file over the limit is not read to its end. */
export type ReadResult = Result<Content | 'too_large'>;

export interface Precondition {
	/** Replace the file only while it is this version. */
	ifMatch?: string;
	/** Never replace a file. */
	create?: boolean;
}

export interface Upload {
	done: Promise<Result<void>>;
	cancel: () => void;
}

/** What the files page asks of one server. The development preview has its own. */
export interface FilesApi {
	list(path: string, signal?: AbortSignal): Promise<Result<Directory>>;
	read(path: string, limit: number, signal?: AbortSignal): Promise<ReadResult>;
	write(
		path: string,
		body: Uint8Array,
		when?: Precondition
	): Promise<Result<{ etag: string | null }>>;
	upload(path: string, file: Blob, replace: boolean, progress: (sent: number) => void): Upload;
	downloadUrl(path: string): string;
	createDirectory(path: string): Promise<Result<void>>;
	rename(from: string, to: string): Promise<Result<void>>;
	remove(paths: string[]): Promise<Result<void>>;
	compress(paths: string[], destination: string): Promise<Result<{ job: Job }>>;
	extract(path: string, destination: string): Promise<Result<{ job: Job }>>;
	job(id: string, signal?: AbortSignal): Promise<Result<Job>>;
	sftp(signal?: AbortSignal): Promise<Result<SftpDetails>>;
	createPassword(): Promise<Result<SftpPassword>>;
	deletePassword(): Promise<Result<void>>;
}

// What a refusal means for a file request. `node_offline` may come after a change was sent, so
// nothing here says that it did not happen.
function explain<T>(result: Result<T>, change: boolean): Result<T> {
	if (result.ok) return result;
	let message = result.message;
	if (result.code === 'node_offline') {
		message = change
			? 'The node did not answer. The change may still happen, so check the files before trying again.'
			: 'The node is not connected or did not answer. Try again in a moment.';
	} else if (result.code === 'rate_limited') {
		// Too many transfers, or a node that has too many file requests to answer. Nothing was sent.
		message = 'Too many file requests are waiting. Try again in a moment.';
	} else if (result.code === 'unavailable') {
		message = change
			? 'The node tried and could not do that.'
			: 'The node tried and could not read that.';
	} else if (result.code === 'unreachable' && change) {
		message = 'The connection broke off. Check the files before trying again.';
	}
	return { ...result, message };
}

function parse(text: string): unknown {
	try {
		return JSON.parse(text);
	} catch {
		return undefined;
	}
}

function refused(status: number, text: string): Failure {
	const body = parse(text);
	return isProblem(body)
		? failure(status, body.code, body.detail)
		: failure(status, codeOf(status));
}

/** The bytes of a response, or nothing once there are more than the limit allows. */
async function readUpTo(response: Response, limit: number): Promise<Uint8Array | undefined> {
	const declared = Number(response.headers.get('content-length'));
	const reader = response.body?.getReader();
	if (!reader) return new Uint8Array();
	const parts: Uint8Array[] = [];
	let length = 0;
	for (;;) {
		if (declared > limit || length > limit) {
			await reader.cancel();
			return undefined;
		}
		const { done, value } = await reader.read();
		if (done) break;
		parts.push(value);
		length += value.length;
	}
	const bytes = new Uint8Array(length);
	let at = 0;
	for (const part of parts) {
		bytes.set(part, at);
		at += part.length;
	}
	return bytes;
}

export function filesApi(serverId: string): FilesApi {
	const base = `/servers/${encodeURIComponent(serverId)}`;
	const content = (path: string) => `/api/v1${base}/files/content?${new URLSearchParams({ path })}`;
	const get = <T>(path: string, options: Parameters<typeof request>[2] = {}) =>
		request<T>('GET', `${base}${path}`, options).then((result) => explain(result, false));
	const change = <T = void>(method: string, path: string, body?: unknown) =>
		request<T>(method, `${base}${path}`, { body }).then((result) => explain(result, true));
	const post = <T = void>(action: string, body: unknown) =>
		change<T>('POST', `/files/${action}`, body);

	return {
		list: (path, signal) => get('/files', { query: { path }, signal }),

		async read(path, limit, signal) {
			try {
				const response = await fetch(content(path), { credentials: 'same-origin', signal });
				if (!response.ok) {
					return explain(refused(response.status, await response.text()), false);
				}
				// An answer that is not the panel's file, such as the app's own page from a proxy.
				if (!response.headers.get('content-type')?.startsWith('application/octet-stream')) {
					return failure(response.status, 'unavailable');
				}
				const bytes = await readUpTo(response, limit);
				const data = bytes ? { bytes, etag: response.headers.get('etag') } : 'too_large';
				return { ok: true, data };
			} catch {
				return failure(0, 'unreachable');
			}
		},

		async write(path, body, when = {}) {
			const headers: Record<string, string> = { 'content-type': 'application/octet-stream' };
			if (when.ifMatch) headers['if-match'] = when.ifMatch;
			if (when.create) headers['if-none-match'] = '*';
			try {
				const response = await fetch(content(path), {
					method: 'PUT',
					credentials: 'same-origin',
					headers,
					body: body as Uint8Array<ArrayBuffer>
				});
				if (!response.ok) {
					return explain(refused(response.status, await response.text()), true);
				}
				return { ok: true, data: { etag: response.headers.get('etag') } };
			} catch {
				return explain(failure(0, 'unreachable'), true);
			}
		},

		// XMLHttpRequest, because fetch cannot tell how much of a body has been sent. The file is
		// handed over as it is, so the browser streams it from disk.
		upload(path, file, replace, progress) {
			const xhr = new XMLHttpRequest();
			const done = new Promise<Result<void>>((resolve) => {
				xhr.upload.onprogress = (event) => progress(event.loaded);
				xhr.onload = () => {
					if (xhr.status === 204) resolve({ ok: true, data: undefined });
					else resolve(explain(refused(xhr.status, xhr.responseText), true));
				};
				xhr.onerror = xhr.onabort = () => resolve(explain(failure(0, 'unreachable'), true));
				xhr.open('PUT', content(path));
				xhr.setRequestHeader('content-type', 'application/octet-stream');
				if (!replace) xhr.setRequestHeader('if-none-match', '*');
				xhr.send(file);
			});
			return { done, cancel: () => xhr.abort() };
		},

		downloadUrl: content,
		createDirectory: (path) => post('directories', { path }),
		rename: (from, to) => post('rename', { from, to }),
		remove: (paths) => post('delete', { paths }),
		compress: (paths, destination) => post<{ job: Job }>('compress', { paths, destination }),
		extract: (path, destination) => post<{ job: Job }>('extract', { path, destination }),
		job: getJob,
		sftp: (signal) => get('/sftp', { signal }),
		createPassword: () => change('POST', '/sftp/password'),
		deletePassword: () => change('DELETE', '/sftp/password')
	};
}
