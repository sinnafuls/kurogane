// The backup, schedule, database and storage endpoints, as docs/api/backups.md, schedules.md
// and databases.md describe them. Their paths are not in the generated schema yet, so the
// shapes are written out here from the contract and can move to the typed client later.
import {
	everyPage,
	failure,
	refusal,
	request,
	type Failure,
	type Job,
	type Result
} from './panel.js';

const BASE = '/api/v1';
const id = encodeURIComponent;
/** The panel asks storage or a database host before it answers these. */
const SLOW = 60_000;

export interface StorageRef {
	id: string;
	name: string;
}

export interface Backup {
	id: string;
	name: string;
	status: 'running' | 'complete' | 'failed';
	/** Percent done, while it is running and can tell. */
	progress: number | null;
	locked: boolean;
	size_bytes: number | null;
	sha256: string | null;
	/** Null for the node's own disk. */
	storage: StorageRef | null;
	scheduled: boolean;
	created_by: string | null;
	/** Why it failed, or what was left out. */
	log: string | null;
	created_at: string;
	finished_at: string | null;
}

export interface BackupSettings {
	/** Null for the node's own disk. */
	storage: StorageRef | null;
	limit: number;
	used: number;
	/** What the caller may choose, besides the node's own disk. */
	choices: StorageRef[];
}

export function backupsApi(serverId: string) {
	const base = `/servers/${id(serverId)}`;
	const one = (backupId: string) => `${base}/backups/${id(backupId)}`;
	return {
		/** Newest first. */
		list: (signal?: AbortSignal) => everyPage<Backup>(`${base}/backups`, signal),
		settings: (signal?: AbortSignal) =>
			request<BackupSettings>('GET', `${base}/backup-settings`, { signal }),
		/** The same key with the same name makes nothing new, so a retry is safe. */
		create: (name: string, key: string) =>
			request<{ backup: Backup; job: Job }>('POST', `${base}/backups`, {
				body: { name },
				headers: { 'idempotency-key': key }
			}),
		update: (backupId: string, body: { name?: string; locked?: boolean }) =>
			request<Backup>('PATCH', one(backupId), { body }),
		remove: (backupId: string) => request<void>('DELETE', one(backupId)),
		cancel: (backupId: string) => request<void>('POST', `${one(backupId)}/cancel`),
		/** `name` is the server's, typed by the person who asks. */
		restore: (backupId: string, name: string) =>
			request<{ job: Job }>('POST', `${one(backupId)}/restore`, { body: { name } }),
		job: (jobId: string, signal?: AbortSignal) =>
			request<Job>('GET', `/jobs/${id(jobId)}`, { signal }),
		downloadHref: (backupId: string) => `${BASE}${one(backupId)}/content`,
		/** `storage_id` null is the node's own disk. What is left out stays. */
		saveSettings: (body: { storage_id?: string | null; limit?: number }) =>
			request<BackupSettings>('PATCH', `${base}/backup-settings`, { body })
	};
}

export type BackupsApi = ReturnType<typeof backupsApi>;

/** S3-compatible storage. The secret key is never sent. */
export interface BackupStorage {
	id: string;
	name: string;
	endpoint: string;
	region: string;
	bucket: string;
	prefix: string;
	path_style: boolean;
	access_key_id: string;
	secret_set: boolean;
	/** How many backups are stored there. */
	backups: number;
	created_at: string;
}

export interface StorageBody {
	name: string;
	endpoint: string;
	region: string;
	bucket: string;
	prefix: string;
	path_style: boolean;
	access_key_id: string;
	secret_access_key: string;
}

/** The panel's storage, for admins, or the signed-in person's own. */
export function storageApi(scope: 'admin' | 'account') {
	const base = `/${scope}/backup-storage`;
	const one = (storageId: string) => `${base}/${id(storageId)}`;
	return {
		list: (signal?: AbortSignal) => request<BackupStorage[]>('GET', base, { signal }),
		create: (body: StorageBody) => request<BackupStorage>('POST', base, { body, timeoutMs: SLOW }),
		update: (storageId: string, body: Partial<StorageBody>) =>
			request<BackupStorage>('PATCH', one(storageId), { body, timeoutMs: SLOW }),
		remove: (storageId: string) => request<void>('DELETE', one(storageId)),
		test: (storageId: string) =>
			request<{ ok: boolean; problem: string | null }>('POST', `${one(storageId)}/test`, {
				timeoutMs: SLOW
			})
	};
}

export type StorageApi = ReturnType<typeof storageApi>;

export type TaskKind = 'command' | 'power' | 'backup' | 'extension' | 'webhook';

export interface ScheduleTask {
	/** Sent with an empty `value`, it keeps the address of that webhook. */
	id?: string;
	kind: TaskKind;
	/** The command, the power action, the backup's name, `{extension}/{action}` or an address. */
	value: string;
	/** After the task before it was begun. */
	delay_seconds: number;
	/** Of a webhook: its host and the last four characters of its address. */
	address_hint?: string;
	/** A webhook's signing secret, only in the answer that sets its address. */
	secret?: string;
}

export type ScheduleTrigger =
	| 'time'
	| 'server.crashed'
	| 'server.running'
	| 'server.offline'
	| 'backup.succeeded'
	| 'backup.failed'
	| 'resource.high';

export type ScheduleCondition =
	| { kind: 'hours'; from: string; to: string; time_zone: string }
	| { kind: 'exit_code'; is: 'zero' | 'nonzero' }
	| { kind: 'out_of_memory'; is: boolean };

export interface ScheduleRun {
	id: string;
	status: 'running' | 'succeeded' | 'failed' | 'missed';
	/** Null when someone ran it by hand. */
	scheduled_for: string | null;
	tasks_begun: number;
	error: string | null;
	created_at: string;
	finished_at: string | null;
}

export interface ScheduleBody {
	name: string;
	/** `time` when left out. */
	trigger?: ScheduleTrigger;
	/** By time only, else null. */
	cron: string | null;
	time_zone: string | null;
	/** With an event only. */
	conditions?: ScheduleCondition[];
	cooldown_seconds?: number | null;
	runs_per_hour?: number | null;
	enabled: boolean;
	tasks: ScheduleTask[];
}

export interface Schedule extends Required<ScheduleBody> {
	id: string;
	/** The server crashed again each time it had started it, so it runs nothing for now. */
	held: boolean;
	/** Null while it is paused, and with an event. */
	next_at: string | null;
	last_run: ScheduleRun | null;
	created_at: string;
}

export function schedulesApi(serverId: string) {
	const base = `/servers/${id(serverId)}/schedules`;
	const one = (scheduleId: string) => `${base}/${id(scheduleId)}`;
	return {
		/** Oldest first. */
		list: (signal?: AbortSignal) => request<Schedule[]>('GET', base, { signal }),
		create: (body: ScheduleBody) => request<Schedule>('POST', base, { body }),
		update: (scheduleId: string, body: Partial<ScheduleBody>) =>
			request<Schedule>('PATCH', one(scheduleId), { body }),
		remove: (scheduleId: string) => request<void>('DELETE', one(scheduleId)),
		run: (scheduleId: string) => request<ScheduleRun>('POST', `${one(scheduleId)}/run`),
		/** The latest 20. */
		runs: (scheduleId: string, signal?: AbortSignal) =>
			request<ScheduleRun[]>('GET', `${one(scheduleId)}/runs`, { signal })
	};
}

export type SchedulesApi = ReturnType<typeof schedulesApi>;

export interface DatabaseHostRef {
	id: string;
	name: string;
	/** Where game servers connect. */
	address: string;
	port: number;
}

export interface Database {
	id: string;
	name: string;
	note: string;
	username: string;
	/** `%` for any address. */
	connect_from: string;
	host: DatabaseHostRef;
	status: 'creating' | 'ready';
	/** Null when the host did not answer in time. */
	size_bytes: number | null;
	created_at: string;
}

export interface DatabaseList {
	items: Database[];
	limit: number;
	/** The hosts that the server may use. */
	hosts: DatabaseHostRef[];
}

export interface CreateDatabase {
	/** The panel chooses when left out. */
	host_id?: string;
	name: string;
	note: string;
	connect_from: string;
}

function refused(status: number, text: string): Failure {
	let body: unknown;
	try {
		body = JSON.parse(text);
	} catch {
		// Not a problem document, such as a proxy's own page.
	}
	return refusal(status, body);
}

const brokenOff = failure(
	0,
	'unreachable',
	'The export broke off before it was complete. Nothing was saved.'
);

/** The last line of an export that is all there. */
const COMPLETE = '-- Complete';

/** Fetched whole before it is saved, so that one that broke off is never saved as a file. */
async function exportSql(
	url: string,
	signal: AbortSignal,
	progress: (received: number) => void
): Promise<Result<Blob>> {
	try {
		const response = await fetch(url, { credentials: 'same-origin', signal });
		if (!response.ok) return refused(response.status, await response.text());
		if (!response.body) return brokenOff;
		// shortcut: the browser holds the whole file; upgrade when exports outgrow its memory
		const parts: Uint8Array<ArrayBuffer>[] = [];
		let received = 0;
		const reader = response.body.getReader();
		for (;;) {
			const { done, value } = await reader.read();
			if (done) break;
			parts.push(value);
			progress((received += value.byteLength));
		}
		const file = new Blob(parts, { type: 'application/sql' });
		const end = await file.slice(-64).text();
		return end.trimEnd().endsWith(COMPLETE) ? { ok: true, data: file } : brokenOff;
	} catch {
		return brokenOff;
	}
}

/** Runs a file in a database. Progress is how much of it has been sent. */
function importSql(url: string, file: Blob, progress: (sent: number) => void) {
	const xhr = new XMLHttpRequest();
	const done = new Promise<Result<{ statements: number }>>((resolve) => {
		xhr.upload.onprogress = (event) => progress(event.loaded);
		xhr.onload = () => {
			if (xhr.status !== 200) return resolve(refused(xhr.status, xhr.responseText));
			try {
				resolve({ ok: true, data: JSON.parse(xhr.responseText) });
			} catch {
				resolve(failure(xhr.status, 'unavailable'));
			}
		};
		xhr.onerror = xhr.onabort = () =>
			resolve(
				failure(
					0,
					'unreachable',
					'The import broke off. Some statements may have been done, so check the database.'
				)
			);
		xhr.open('POST', url);
		xhr.setRequestHeader('content-type', 'application/sql');
		xhr.send(file);
	});
	return { done, cancel: () => xhr.abort() };
}

export function databasesApi(serverId: string) {
	const base = `/servers/${id(serverId)}`;
	const one = (databaseId: string) => `${base}/databases/${id(databaseId)}`;
	return {
		list: (signal?: AbortSignal) => request<DatabaseList>('GET', `${base}/databases`, { signal }),
		create: (body: CreateDatabase) =>
			request<Database>('POST', `${base}/databases`, { body, timeoutMs: SLOW }),
		/** `name` must be the database's, typed by the person who asks. */
		remove: (databaseId: string, name: string) =>
			request<void>('DELETE', one(databaseId), { body: { name }, timeoutMs: SLOW }),
		password: (databaseId: string) =>
			request<{ password: string }>('GET', `${one(databaseId)}/password`),
		newPassword: (databaseId: string) =>
			request<{ password: string }>('POST', `${one(databaseId)}/password`, { timeoutMs: SLOW }),
		setLimit: (limit: number) =>
			request<{ limit: number }>('PATCH', `${base}/database-settings`, { body: { limit } }),
		exportSql: (databaseId: string, signal: AbortSignal, progress: (received: number) => void) =>
			exportSql(`${BASE}${one(databaseId)}/export`, signal, progress),
		importSql: (databaseId: string, file: Blob, progress: (sent: number) => void) =>
			importSql(`${BASE}${one(databaseId)}/import`, file, progress)
	};
}

export type DatabasesApi = ReturnType<typeof databasesApi>;

export type DatabaseTls = 'off' | 'required' | 'verified';

/** A MySQL or MariaDB server. Its password is never sent. */
export interface DatabaseHost {
	id: string;
	name: string;
	/** Where the panel connects. */
	address: string;
	port: number;
	/** Where game servers connect, when that is another address. */
	public_address: string | null;
	public_port: number | null;
	tls: DatabaseTls;
	username: string;
	password_set: boolean;
	/** Null for servers on every node. */
	node_id: string | null;
	databases: number;
	created_at: string;
}

export interface DatabaseHostBody {
	name: string;
	address: string;
	port: number;
	public_address: string | null;
	public_port: number | null;
	tls: DatabaseTls;
	username: string;
	password: string;
	node_id: string | null;
}

const HOSTS = '/admin/database-hosts';
const host = (hostId: string) => `${HOSTS}/${id(hostId)}`;

/** For admins. Anyone else gets `not_found`. */
export const databaseHostsApi = {
	list: (signal?: AbortSignal) => request<DatabaseHost[]>('GET', HOSTS, { signal }),
	create: (body: DatabaseHostBody) =>
		request<DatabaseHost>('POST', HOSTS, { body, timeoutMs: SLOW }),
	update: (hostId: string, body: Partial<DatabaseHostBody>) =>
		request<DatabaseHost>('PATCH', host(hostId), { body, timeoutMs: SLOW }),
	remove: (hostId: string) => request<void>('DELETE', host(hostId)),
	test: (hostId: string) =>
		request<{ ok: boolean; problem: string | null; version: string | null }>(
			'POST',
			`${host(hostId)}/test`,
			{ timeoutMs: SLOW }
		)
};

export type DatabaseHostsApi = typeof databaseHostsApi;
