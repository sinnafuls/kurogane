// The files and SFTP calls of docs/api/files.md. The JSON ones go through the typed client; a
// file's bytes are fetched and sent by hand, to read no more than wanted and to report progress.
import { waitInWords } from '../auth/session.js';
import { api } from './client.js';
import {
	codeOf,
	failure,
	getJob,
	isProblem,
	type Failure,
	type Job,
	type Result
} from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type Directory = Schemas['Directory'];
export type FileEntry = Schemas['FileEntry'];
export type FileKind = Schemas['FileKind'];
export type SftpDetails = Schemas['SftpDetails'];
export type SftpPassword = Schemas['SftpPassword'];

const TIMEOUT_MS = 10_000;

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

/** What the SFTP page asks of one server. */
export interface SftpApi extends Pick<FilesApi, 'sftp' | 'createPassword' | 'deletePassword'> {
	/** Makes the person's own password the one for this server. */
	setPassword(password: string): Promise<Result<void>>;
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

/** A refusal, from the body of its answer. */
function refusal(status: number, body: unknown): Failure {
	if (!isProblem(body)) return failure(status, codeOf(status));
	const failed = failure(status, body.code, body.detail);
	for (const { field, message } of body.errors ?? []) failed.fields[field] ??= message;
	return failed;
}

function refused(status: number, text: string): Failure {
	return refusal(status, parse(text));
}

/** One call of the typed client, with a time limit, as a result. */
async function send<T>(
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

export function filesApi(serverId: string): FilesApi & SftpApi {
	const params = { path: { id: serverId } };
	const content = (path: string) =>
		`/api/v1/servers/${encodeURIComponent(serverId)}/files/content?${new URLSearchParams({ path })}`;
	const change = <T>(call: Parameters<typeof send<T>>[0]) =>
		send(call).then((result) => explain(result, true));
	const read = <T>(call: Parameters<typeof send<T>>[0], cancelled?: AbortSignal) =>
		send(call, cancelled).then((result) => explain(result, false));

	/** A call that makes a password. Its 429 is the person's own limit, and not the node's. */
	async function makePassword<T>(
		call: (signal: AbortSignal) => Promise<{ data?: T; error?: unknown; response: Response }>
	): Promise<Result<T>> {
		let retryAfter: string | null = null;
		const result = await send<T>(async (signal) => {
			const answer = await call(signal);
			retryAfter = answer.response.headers.get('Retry-After');
			return answer;
		});
		if (!result.ok && result.code === 'rate_limited') {
			const message = `Too many new passwords. Try again ${waitInWords(retryAfter)}.`;
			return { ...result, message };
		}
		return explain(result, true);
	}

	return {
		list: (path, signal) =>
			read(
				(signal) =>
					api.GET('/api/v1/servers/{id}/files', {
						params: { ...params, query: { path } },
						signal
					}),
				signal
			),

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
		createDirectory: (path) =>
			change((signal) =>
				api.POST('/api/v1/servers/{id}/files/directories', { params, body: { path }, signal })
			),
		rename: (from, to) =>
			change((signal) =>
				api.POST('/api/v1/servers/{id}/files/rename', { params, body: { from, to }, signal })
			),
		remove: (paths) =>
			change((signal) =>
				api.POST('/api/v1/servers/{id}/files/delete', { params, body: { paths }, signal })
			),
		compress: (paths, destination) =>
			change((signal) =>
				api.POST('/api/v1/servers/{id}/files/compress', {
					params,
					body: { paths, destination },
					signal
				})
			),
		extract: (path, destination) =>
			change((signal) =>
				api.POST('/api/v1/servers/{id}/files/extract', {
					params,
					body: { path, destination },
					signal
				})
			),
		job: getJob,
		sftp: (signal) =>
			read((signal) => api.GET('/api/v1/servers/{id}/sftp', { params, signal }), signal),
		createPassword: () =>
			makePassword<SftpPassword>((signal) =>
				api.POST('/api/v1/servers/{id}/sftp/password', { params, signal })
			),
		setPassword: (password) =>
			makePassword<void>((signal) =>
				api.PUT('/api/v1/servers/{id}/sftp/password', { params, body: { password }, signal })
			),
		deletePassword: () =>
			change((signal) => api.DELETE('/api/v1/servers/{id}/sftp/password', { params, signal }))
	};
}
