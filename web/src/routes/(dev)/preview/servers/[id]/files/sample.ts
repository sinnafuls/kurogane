// A server's directory held in memory, standing in for the panel. Nothing is sent anywhere.
import type { FileEntry, FileKind, FilesApi, SftpDetails } from '#lib/api/files.js';
import type { Failure, Job, Result } from '#lib/api/panel.js';
import { join, nameOf, parentOf } from '#lib/features/files/paths.js';

const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;

interface Node {
	kind: FileKind;
	target?: FileKind | null;
	size: number;
	at: number;
	text?: string;
}

const properties = `# Minecraft server properties
allow-flight=false
difficulty=hard
enable-command-block=false
enforce-whitelist=true
gamemode=survival
level-name=world
max-players=20
motd=Friday night survival
online-mode=true
pvp=true
server-port=25565
simulation-distance=8
spawn-protection=16
view-distance=12
white-list=true
`;

function failure(code: Failure['code'], message: string, status = 409): Failure {
	return { ok: false, status, code, message, fields: {} };
}

const ok = <T>(data: T): Result<T> => ({ ok: true, data });
const wait = (ms = 150) => new Promise((done) => setTimeout(done, ms));

function tree(variant: string | null): Map<string, Node> {
	const now = Date.now();
	const nodes = new Map<string, Node>();
	if (variant === 'empty') return nodes;
	const folder = (path: string, ago: number) =>
		nodes.set(path, { kind: 'directory', size: 0, at: now - ago });
	const file = (path: string, size: number, ago: number, text?: string) =>
		nodes.set(path, { kind: 'file', size, at: now - ago, text });
	folder('/logs', 2 * MINUTE);
	folder('/plugins', DAY);
	folder('/world', 4 * MINUTE);
	folder('/world_nether', 4 * MINUTE);
	folder('/world_the_end', 3 * DAY);
	file('/world/eula.txt', 10, DAY, 'eula=true\n');
	file('/bukkit.yml', 1126, 15 * DAY, 'settings:\n  allow-end: true\n  warn-on-overload: true\n');
	file('/eula.txt', 158, 15 * DAY, 'eula=true\n');
	file('/ops.json', 242, 7 * DAY, '[\n  { "name": "ironfox", "level": 4 }\n]\n');
	file('/paper.jar', 52_219_000, 15 * DAY);
	file('/server.properties', 1434, 0, properties);
	file('/spigot.yml', 4710, 15 * DAY, 'messages:\n  restart: Server is restarting\n');
	file('/whitelist.json', 1024, 7 * DAY, '[]\n');
	file('/logs/latest.log', 18_300, 2 * MINUTE, '[21:04:11] Starting minecraft server\n');
	file('/logs/2026-12-26-1.log.gz', 41_000, DAY);
	file('/plugins/dynmap.zip', 3_400_000, 2 * DAY);
	file('/plugins/evil\u202egnp.jar', 2048, DAY);
	nodes.set('/plugins/shared', { kind: 'symlink', target: 'directory', size: 0, at: now - DAY });
	nodes.set('/plugins/gone', { kind: 'symlink', target: null, size: 0, at: now - DAY });
	nodes.set('/plugins/pipe', { kind: 'other', size: 0, at: now - DAY });
	if (variant === 'many') {
		for (let at = 0; at < 10_000; at++) file(`/region-${at}.mca`, at * 4096, at * MINUTE);
	}
	return nodes;
}

export function sampleFiles(variant: string | null): FilesApi {
	const nodes = tree(variant);
	const jobs = new Map<string, { job: Job; destination: string }>();
	let password: string | null = null;
	let version = 1;

	const under = (path: string) =>
		[...nodes.keys()].filter((key) => key === path || key.startsWith(`${path}/`));
	const put = (path: string, size: number, text?: string) =>
		nodes.set(path, { kind: 'file', size, at: Date.now(), text });

	const inside = (field: string): Failure => ({
		...failure('validation_failed', 'The request is not valid.', 422),
		fields: { [field]: 'That is inside what is being moved or packed.' }
	});

	function rename(from: string, to: string): Result<void> {
		if (to.startsWith(`${from}/`)) return inside('to');
		if (nodes.has(to)) return failure('file_exists', 'Something with that name is already there.');
		for (const key of under(from)) {
			nodes.set(to + key.slice(from.length), nodes.get(key)!);
			nodes.delete(key);
		}
		return ok(undefined);
	}

	function start(kind: 'compress' | 'extract', destination: string): Result<{ job: Job }> {
		const job: Job = {
			id: crypto.randomUUID(),
			kind,
			server_id: 'sample',
			status: 'running',
			progress: 0,
			error: null,
			created_at: new Date().toISOString(),
			finished_at: null
		};
		jobs.set(job.id, { job, destination });
		return ok({ job });
	}

	return {
		async list(path) {
			if (variant === 'loading') return new Promise(() => {});
			// The `pick-` states affect only folders below the root, as the folder picker asks for them.
			if (path !== '/' && variant === 'pick-loading') return new Promise(() => {});
			await wait();
			if (variant === 'node-offline') {
				return failure('node_offline', 'The node is not connected or did not answer.', 503);
			}
			if (variant === 'error' || (path !== '/' && variant === 'pick-error')) {
				return failure('unavailable', 'The node tried and could not read that.', 503);
			}
			const entries: FileEntry[] = [...nodes]
				.filter(([key]) => parentOf(key) === path)
				.map(([key, node]) => ({
					name: nameOf(key),
					kind: node.kind,
					target_kind: node.target ?? null,
					size_bytes: node.size,
					modified_at: new Date(node.at).toISOString()
				}));
			return ok({
				path,
				entries,
				truncated: variant === 'truncated' || (path !== '/' && variant === 'pick-truncated')
			});
		},

		async read(path, limit) {
			await wait();
			const node = nodes.get(path);
			if (!node) return failure('not_found', 'That no longer exists.', 404);
			if (node.size > limit) return ok('too_large');
			const bytes =
				node.text === undefined
					? new Uint8Array([0x50, 0x4b, 0, 0xff])
					: new TextEncoder().encode(node.text);
			return ok({ bytes, etag: `"${node.at}"` });
		},

		async write(path, body, when = {}) {
			await wait();
			const node = nodes.get(path);
			if (when.create && node) {
				return failure('file_exists', 'Something with that name is already there.');
			}
			// `?state=changed` behaves as if someone else had written the file meanwhile.
			if (when.ifMatch && (variant === 'changed' || when.ifMatch !== `"${node?.at}"`)) {
				return failure('file_changed', 'The file has changed since it was opened.');
			}
			put(path, body.length, new TextDecoder().decode(body));
			version += 1;
			return ok({ etag: `"${nodes.get(path)!.at}"` });
		},

		upload(path, file, replace, progress) {
			let timer: ReturnType<typeof setInterval>;
			let finish: (result: Result<void>) => void;
			const done = new Promise<Result<void>>((resolve) => {
				finish = resolve;
				if (!replace && nodes.has(path)) {
					resolve(failure('file_exists', 'Something with that name is already there.'));
					return;
				}
				let sent = 0;
				// Slow enough to see the bar, whatever the size of the file.
				timer = setInterval(() => {
					sent = Math.min(file.size, sent + Math.max(1, file.size / 40));
					progress(sent);
					if (sent < file.size) return;
					clearInterval(timer);
					put(path, file.size);
					resolve(ok(undefined));
				}, 250);
			});
			return {
				done,
				cancel: () => {
					clearInterval(timer);
					finish(failure('unreachable', 'Cancelled', 0));
				}
			};
		},

		downloadUrl: (path) =>
			`data:application/octet-stream,${encodeURIComponent(nodes.get(path)?.text ?? '')}`,

		async createDirectory(path) {
			await wait();
			if (nodes.has(path)) {
				return failure('file_exists', 'Something with that name is already there.');
			}
			nodes.set(path, { kind: 'directory', size: 0, at: Date.now() });
			return ok(undefined);
		},

		async rename(from, to) {
			await wait();
			if (variant === 'pick-refused') {
				return {
					...failure('validation_failed', 'The request is not valid.', 422),
					fields: { to: 'A directory cannot be moved into itself.' }
				};
			}
			return rename(from, to);
		},

		async remove(paths) {
			await wait();
			for (const path of paths) for (const key of under(path)) nodes.delete(key);
			return ok(undefined);
		},

		async compress(paths, destination) {
			await wait();
			if (paths.some((path) => destination === path || destination.startsWith(`${path}/`))) {
				return inside('destination');
			}
			if (nodes.has(destination)) {
				return failure('file_exists', 'Something with that name is already there.');
			}
			return start('compress', destination);
		},

		async extract(path, destination) {
			await wait();
			// `pick-refused` and `pick-conflict` show what the panel may answer.
			if (variant === 'pick-refused') {
				return {
					...failure('validation_failed', 'The request is not valid.', 422),
					fields: { path: 'Only .zip, .tar, .tar.gz and .tgz files can be extracted.' }
				};
			}
			if (variant === 'pick-conflict') {
				return failure('conflict', 'The server does not allow that right now.');
			}
			return start('extract', join(destination, `${nameOf(path)}-contents`));
		},

		async job(id) {
			const found = jobs.get(id)!;
			const progress = Math.min(100, (found.job.progress ?? 0) + 7);
			found.job = { ...found.job, progress, status: progress === 100 ? 'succeeded' : 'running' };
			if (progress === 100) put(found.destination, 120_000 + version);
			return ok(found.job);
		},

		async sftp() {
			await wait();
			const details: SftpDetails = {
				host: '203.0.113.10',
				port: 2022,
				username: 'sin.9f2c41ab07de',
				host_key_fingerprint: 'SHA256:pZ1q8mVx0c2nQ7w4Ls9eRkT6uYbHfJd3aGiOoP5sXvM',
				password_created_at: password
			};
			return ok(details);
		},

		async createPassword() {
			await wait();
			password = new Date().toISOString();
			return ok({ password: 'k3Fv9QmT2xLpA7dRz4NcW8sYbH6jE1uG' });
		},

		async deletePassword() {
			await wait();
			password = null;
			return ok(undefined);
		}
	};
}
