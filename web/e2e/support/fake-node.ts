// A node played by the test. It enrols and connects over TLS exactly as `docs/nodes.md` says a
// daemon does, so the panel cannot tell it from one, but it runs no containers.
import { execFileSync } from 'node:child_process';
import { createHash, randomUUID, X509Certificate } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import http2 from 'node:http2';
import { tmpdir } from 'node:os';
import path from 'node:path';
import tls from 'node:tls';
import { decode, Double, encode, type Field } from './protobuf';

const panelName = 'panel.kurogane.internal';
const service = '/kurogane.node.v1.NodeGateway';

const states = {
	created: 1,
	installing: 2,
	install_failed: 3,
	offline: 4,
	starting: 5,
	running: 6,
	stopping: 7,
	crashed: 8
} as const;
export type State = keyof typeof states;

const powers = ['', 'start', 'stop', 'restart', 'kill'] as const;
const outcomes = { accepted: 1, conflict: 2, unknownServer: 3 } as const;
export const sources = { server: 1, install: 2, daemon: 3 } as const;

export const readyLine = 'Done (1.0s)! For help, type "help"';
export const installProblem = 'The install script exited with code 1.';
export const installFailureLine = 'curl: (22) The requested URL returned error: 404';

interface Line {
	seq: number;
	at: number;
	source: number;
	text: string;
}

interface Trashed {
	id: string;
	path: string;
	directory: boolean;
	files: [string, StoredFile][];
	folders: string[];
	size: number;
	at: number;
}

interface Held {
	state: State;
	asleep?: boolean;
	changedAt: number;
	startedAt?: number;
	exitCode?: number;
	outOfMemory: boolean;
	problem: string;
	/** The private network its settings name, as the node reports it. */
	network?: { id: string; alias: string };
	lines: Line[];
}

export interface Received {
	serverId: string;
	kind: string;
	input?: string;
	/** The settings of an `apply`. */
	spec?: Spec;
}

/** The parts of `ServerSpec` that tests look at. */
export interface Spec {
	image: string;
	startup: string;
	environment: Record<string, string>;
	/** The private network the server is to be in. */
	network?: { id: string; alias: string };
}

function specOf(data: Buffer): Spec {
	const spec = decode(data);
	const pairs = spec.all(3).map((entry) => {
		const pair = decode(entry);
		return [pair.text(1), pair.text(2)];
	});
	const network = spec.bytes(12);
	return {
		image: spec.text(1),
		startup: spec.text(2),
		environment: Object.fromEntries(pairs),
		network: network && { id: decode(network).text(1), alias: decode(network).text(2) }
	};
}

/** `FileKind` and `FileOutcome` of `node.proto`. */
const fileKinds = { file: 1, directory: 2 } as const;
const fileOutcomes = { ok: 1, notFound: 2, exists: 3, changed: 4, invalid: 9, failed: 10 } as const;

/** What it says it sees on a node of another panel. */
export const sourceHostKey = 'SHA256:RBNvo1WzZ4oRRq0W9+hknpT7T8If536DEMBg9hyq/4o';
export const sftpPort = 2299;
export const hostKey = 'SHA256:47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU';

export interface StoredFile {
	data: Buffer;
	version: string;
	at: number;
}

/** Stands for the archive a node makes of a server it is about to lose. */
const packed = Buffer.from('the files of a server');

const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

/** The workspace's version, which is the one a daemon of this build would send. */
function version(): string {
	const manifest = readFileSync(new URL('../../../Cargo.toml', import.meta.url), 'utf8');
	const found = /\[workspace\.package\][^[]*?\nversion = "([^"]+)"/.exec(manifest)?.[1];
	if (!found) throw new Error('no workspace version in Cargo.toml');
	return found;
}

function pem(der: Buffer): string {
	return new X509Certificate(der).toString();
}

function frame(message: Buffer): Buffer {
	const head = Buffer.alloc(5);
	head.writeUInt32BE(message.length, 1);
	return Buffer.concat([head, message]);
}

/** Splits a gRPC stream back into messages. */
function frames(onMessage: (message: Buffer) => void): (chunk: Buffer) => void {
	let held = Buffer.alloc(0);
	return (chunk) => {
		held = Buffer.concat([held, chunk]);
		while (held.length >= 5) {
			const length = held.readUInt32BE(1);
			if (held.length < 5 + length) return;
			onMessage(held.subarray(5, 5 + length));
			held = held.subarray(5 + length);
		}
	};
}

/** The authority the panel sends, if it is the one the token names. */
async function pinnedAuthority(port: number, token: string): Promise<string> {
	const socket = tls.connect({
		host: '127.0.0.1',
		port,
		servername: panelName,
		ALPNProtocols: ['h2'],
		rejectUnauthorized: false
	});
	await once(socket, 'secureConnect');
	const authority = socket.getPeerCertificate(true).issuerCertificate?.raw;
	socket.destroy();
	const named = token.split('_').at(-1);
	if (!authority || createHash('sha256').update(authority).digest('hex') !== named) {
		throw new Error('the panel did not show the authority the token names');
	}
	return pem(authority);
}

function certificateRequest(): { key: string; request: Buffer } {
	const directory = mkdtempSync(path.join(tmpdir(), 'kurogane-node-'));
	try {
		const key = path.join(directory, 'key.pem');
		const request = path.join(directory, 'request.der');
		const curve = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1'];
		const out = ['-nodes', '-keyout', key, '-outform', 'DER', '-out', request];
		execFileSync('openssl', ['req', '-new', ...curve, ...out, '-subj', '/CN=node'], {
			stdio: 'pipe'
		});
		return { key: readFileSync(key, 'utf8'), request: readFileSync(request) };
	} finally {
		rmSync(directory, { recursive: true, force: true });
	}
}

async function open(port: number, options: http2.SecureClientSessionOptions) {
	const session = http2.connect(`https://127.0.0.1:${port}`, {
		servername: panelName,
		...options
	});
	await once(session, 'connect');
	session.on('error', () => {});
	return session;
}

const headers = (method: string) => ({
	':method': 'POST',
	':path': `${service}/${method}`,
	'content-type': 'application/grpc',
	te: 'trailers'
});

export class FakeNode {
	/** Every command the panel sent, oldest first. */
	readonly commands: Received[] = [];
	/** Installs end with a failure. */
	failInstalls = false;
	/** Installs stay under way until `finishInstall`. */
	holdInstalls = false;

	/** Each server's files by path relative to its directory. Directories follow from them. */
	private readonly files = new Map<string, Map<string, StoredFile>>();
	private versions = 0;
	/** Folders that were made, which may hold nothing. */
	private readonly folders = new Map<string, Set<string>>();
	/** Listings fail while this is set. */
	failListings = false;
	/** Uploads are taken and never confirmed while this is set. */
	holdUploads = false;
	/** Renames are refused while this is set, as for a link that leads back into itself. */
	refuseRenames = false;
	/** Packing for a move stays half done while this is set, until the panel cancels it. */
	holdPacking = false;
	/** Why packing for a move fails, when it is to. */
	failPacking = '';
	/** Who every game says is playing. While this is undefined, a question to a game gets no
	 * answer, as from a daemon older than the question. */
	game?: { online: number; max: number; map: string; players: string[] };
	/** The directories the node allows to be mounted, told to the panel when it connects. */
	mounts: string[] = [];
	/** SHA-256 of the program it says it runs. */
	build = Buffer.alloc(0);

	/** Copying from another panel stays half done until `finishImport`. */
	holdImports = false;

	/** What each server's trash holds, newest first. */
	private readonly trash = new Map<string, Trashed[]>();
	private readonly imports = new Map<string, string>();
	private readonly servers = new Map<string, Held>();
	private session?: http2.ClientHttp2Session;
	private stream?: http2.ClientHttp2Stream;
	private beat?: NodeJS.Timeout;

	private constructor(
		private readonly port: number,
		private readonly authority: string,
		private readonly certificate: string,
		private readonly key: string
	) {}

	static async enroll(token: string, panelAddress: string): Promise<FakeNode> {
		const port = Number(panelAddress.split(':').at(-1));
		const authority = await pinnedAuthority(port, token);
		const { key, request } = certificateRequest();
		const session = await open(port, { ca: authority });
		try {
			const stream = session.request(headers('Enroll'));
			let status: unknown;
			let detail: unknown;
			let reply: Buffer | undefined;
			const note = (got: http2.IncomingHttpHeaders) => {
				status ??= got['grpc-status'];
				detail ??= got['grpc-message'];
			};
			stream.on('response', note);
			stream.on('trailers', note);
			stream.on(
				'data',
				frames((message) => (reply = message))
			);
			stream.end(
				frame(
					encode([
						[1, token],
						[2, request]
					])
				)
			);
			await once(stream, 'end');
			const certificate = reply && decode(reply).bytes(2);
			if (status !== '0' || !certificate) {
				throw new Error(`enrolment refused: ${String(status)} ${String(detail)}`);
			}
			return new FakeNode(port, authority, pem(certificate), key);
		} finally {
			session.close();
		}
	}

	/** Opens the stream and resolves once the panel has welcomed the node. */
	async connect(): Promise<void> {
		this.disconnect();
		const session = await open(this.port, {
			ca: this.authority,
			cert: this.certificate,
			key: this.key
		});
		this.session = session;
		const stream = session.request(headers('Connect'));
		stream.on('error', () => {});
		await new Promise<void>((resolve, reject) => {
			const fail = (why: string) => reject(new Error(`the panel did not welcome us: ${why}`));
			const timer = setTimeout(() => fail('no answer'), 10_000);
			const refused = (got: http2.IncomingHttpHeaders) => {
				if (got['grpc-status'] && got['grpc-status'] !== '0') {
					fail(`${String(got['grpc-status'])} ${String(got['grpc-message'])}`);
				}
			};
			stream.on('response', refused);
			stream.on('trailers', refused);
			stream.on('close', () => fail('closed'));
			stream.on(
				'data',
				frames((data) => {
					const message = decode(data);
					const welcome = message.bytes(1);
					const command = message.bytes(2);
					const file = message.bytes(3);
					const transfer = message.bytes(4);
					const backup = message.bytes(6);
					const hostKeyAsked = message.bytes(8);
					const portAsked = message.bytes(9);
					if (portAsked) {
						this.answerPort(decode(portAsked).text(1));
					} else if (hostKeyAsked) {
						this.send(
							11,
							encode([
								[1, decode(hostKeyAsked).text(1)],
								[2, sourceHostKey]
							])
						);
					} else if (backup) {
						this.answerBackup(backup);
					} else if (file) {
						this.answerFile(file);
					} else if (transfer) {
						this.transfer(transfer);
					} else if (welcome) {
						clearTimeout(timer);
						this.stream = stream;
						this.resume(welcome);
						resolve();
					} else if (command) {
						void this.obey(command);
					}
				})
			);
			stream.write(frame(encode([[1, this.hello()]])));
		});
		stream.on('close', () => {
			if (this.stream === stream) this.disconnect();
		});
		this.beat = setInterval(() => this.heartbeat(), 5000);
		this.heartbeat();
	}

	disconnect(): void {
		clearInterval(this.beat);
		this.stream = undefined;
		this.session?.destroy();
		this.session = undefined;
	}

	/** Lines of server output. */
	say(serverId: string, ...texts: string[]): void {
		for (const text of texts) this.line(serverId, text, sources.server);
	}

	/** Puts a file there, as the game would. */
	put(serverId: string, path: string, data: string | Buffer): void {
		let files = this.files.get(serverId);
		if (!files) this.files.set(serverId, (files = new Map()));
		files.set(path, { data: Buffer.from(data), version: `v${++this.versions}`, at: Date.now() });
	}

	file(serverId: string, path: string): Buffer | undefined {
		return this.files.get(serverId)?.get(path)?.data;
	}

	/** Stopped because nobody played, and listening for someone who joins. */
	sleep(serverId: string): void {
		this.report(serverId, 'offline', { exitCode: 0, asleep: true });
	}

	crash(serverId: string): void {
		this.report(serverId, 'crashed', { exitCode: 1 });
	}

	finishInstall(serverId: string): void {
		if (this.failInstalls) {
			this.line(serverId, installFailureLine, sources.install);
			this.report(serverId, 'install_failed', { exitCode: 1, problem: installProblem });
		} else {
			this.report(serverId, 'offline', { exitCode: 0 });
		}
	}

	state(serverId: string): State | undefined {
		return this.servers.get(serverId)?.state;
	}

	/** `PortAnswer` with a `GameStatus`. */
	private answerPort(requestId: string): void {
		if (!this.game) return;
		const { online, max, map, players } = this.game;
		const named = players.map((name): Field => [1, encode([[1, name]])]);
		const status = encode([
			[1, online],
			[2, max],
			[3, map],
			[6, encode(named)]
		]);
		this.send(
			12,
			encode([
				[1, requestId],
				[3, status]
			])
		);
	}

	private send(number: number, message: Buffer): void {
		if (this.stream && !this.stream.closed && !this.stream.writableEnded) {
			this.stream.write(frame(encode([[number, message]])));
		}
	}

	private hello(): Buffer {
		const system = encode([
			[1, 'Debian 13'],
			[2, 'x86_64'],
			[3, 8],
			[4, 32 * 1024 ** 3],
			[5, 500 * 1024 ** 3]
		]);
		return encode([
			[1, version()],
			[2, system],
			[
				4,
				encode([
					[1, sftpPort],
					[2, hostKey]
				])
			],
			...[...this.servers].map(([id, held]): Field => [3, this.status(id, held)]),
			...this.mounts.map((path): Field => [6, path]),
			[7, this.build],
			[8, true]
		]);
	}

	/** Sends what follows the panel's copy of each console, as a daemon does. */
	private resume(welcome: Buffer): void {
		const positions = new Map(
			decode(welcome)
				.all(2)
				.map((data) => decode(data))
				.map((position) => [position.text(1), position.number(2)])
		);
		for (const [id, held] of this.servers) {
			const after = positions.get(id) ?? 0;
			this.batch(
				id,
				held.lines.filter((line) => line.seq > after)
			);
		}
	}

	private batch(serverId: string, lines: Line[]): void {
		if (lines.length === 0) return;
		const fields = lines.map((line): Field => [
			2,
			encode([
				[1, line.seq],
				[2, line.at],
				[3, line.source],
				[4, line.text]
			])
		]);
		this.send(5, encode([[1, serverId], ...fields]));
	}

	/** What it does not know it answers as failed, so no test passes by accident. */
	private answerFile(data: Buffer): void {
		const request = decode(data);
		const [id, serverId] = [request.text(1), request.text(2)];
		const answer = (outcome: number, entries: Field[] = []) =>
			this.send(6, encode([[1, id], [2, outcome], ...entries]));
		const list = request.bytes(3);
		const make = request.bytes(4);
		const rename = request.bytes(5);
		const remove = request.bytes(6);
		const compress = request.bytes(7);
		const extract = request.bytes(8);
		const read = request.bytes(9);
		const measure = request.bytes(11);
		const hash = request.bytes(10);
		if (hash) {
			const directory = decode(hash).text(1);
			const prefix = directory === '' ? '' : `${directory}/`;
			const hashes = [...(this.files.get(serverId) ?? [])]
				.filter(([path]) => path.startsWith(prefix) && !path.slice(prefix.length).includes('/'))
				.map(([path, file]): Field => {
					const digest = (name: string) => createHash(name).update(file.data).digest();
					return [
						7,
						encode([
							[1, path.slice(prefix.length)],
							[2, file.data.length],
							[3, file.at],
							[4, digest('sha1')],
							[5, digest('sha256')],
							[6, digest('sha512')]
						])
					];
				});
			answer(fileOutcomes.ok, hashes);
		} else if (read) {
			const wanted = decode(read);
			const max = wanted.number(2);
			const found = wanted
				.all(1)
				.map(String)
				.flatMap((path): Field[] => {
					const file = this.files.get(serverId)?.get(path);
					if (!file) return [];
					const data = wanted.number(3) ? file.data.subarray(-max) : file.data.subarray(0, max);
					const content = encode([
						[1, path],
						[2, data],
						[3, file.data.length],
						[4, file.at],
						[5, file.version]
					]);
					return [[6, content]];
				});
			answer(fileOutcomes.ok, found);
		} else if (measure) {
			const sizes = decode(measure)
				.all(1)
				.map(String)
				.filter((path) => this.exists(serverId, path))
				.map((path): Field => {
					const files = this.files.get(serverId);
					const size = this.below(files?.keys(), path).reduce(
						(sum, file) => sum + files!.get(file)!.data.length,
						0
					);
					return [
						8,
						encode([
							[1, path],
							[2, size],
							[3, Date.now()]
						])
					];
				});
			answer(fileOutcomes.ok, sizes);
		} else if (list) {
			const found = this.failListings ? undefined : this.list(serverId, decode(list).text(1));
			if (this.failListings) answer(fileOutcomes.failed);
			else if (!found) answer(fileOutcomes.notFound);
			else answer(fileOutcomes.ok, found);
		} else if (make) {
			const path = decode(make).text(1);
			if (this.exists(serverId, path)) return answer(fileOutcomes.exists);
			this.folder(serverId).add(path);
			answer(fileOutcomes.ok);
		} else if (rename) {
			const [from, to] = [decode(rename).text(1), decode(rename).text(2)];
			if (this.refuseRenames) return answer(fileOutcomes.invalid);
			if (!this.exists(serverId, from)) return answer(fileOutcomes.notFound);
			if (this.exists(serverId, to)) return answer(fileOutcomes.exists);
			const moved = (path: string) => to + path.slice(from.length);
			const files = this.files.get(serverId);
			for (const path of this.below(files?.keys(), from)) {
				files?.set(moved(path), files.get(path)!);
				files?.delete(path);
			}
			const folders = this.folder(serverId);
			for (const path of this.below(folders.values(), from)) {
				folders.add(moved(path));
				folders.delete(path);
			}
			answer(fileOutcomes.ok);
		} else if (remove) {
			const asked = decode(remove);
			for (const gone of asked.all(1).map(String)) {
				if (asked.number(2)) this.discard(serverId, gone);
				for (const path of this.below(this.files.get(serverId)?.keys(), gone)) {
					this.files.get(serverId)?.delete(path);
				}
				for (const path of this.below(this.folders.get(serverId)?.values(), gone)) {
					this.folders.get(serverId)?.delete(path);
				}
			}
			answer(fileOutcomes.ok);
		} else if (request.has(12)) {
			const week = 7 * 24 * 3600 * 1000;
			const items = (this.trash.get(serverId) ?? []).map((item): Field => [
				9,
				encode([
					[1, item.id],
					[2, item.path],
					[3, item.directory ? fileKinds.directory : fileKinds.file],
					[4, item.size],
					[5, item.at],
					[6, item.at + week]
				])
			]);
			answer(fileOutcomes.ok, items);
		} else if (request.bytes(13)) {
			for (const wanted of decode(request.bytes(13)!).all(1).map(String)) {
				const held = this.trash.get(serverId) ?? [];
				const item = held.find((one) => one.id === wanted);
				if (!item) return answer(fileOutcomes.notFound);
				if (this.exists(serverId, item.path)) return answer(fileOutcomes.exists);
				for (const [path, file] of item.files) this.put(serverId, path, file.data);
				for (const path of item.folders) this.folder(serverId).add(path);
				held.splice(held.indexOf(item), 1);
			}
			answer(fileOutcomes.ok);
		} else if (request.bytes(14)) {
			const asked = decode(request.bytes(14)!);
			const ids = new Set(asked.all(1).map(String));
			const kept = (this.trash.get(serverId) ?? []).filter((item) => !ids.has(item.id));
			this.trash.set(serverId, asked.number(2) ? [] : kept);
			answer(fileOutcomes.ok);
		} else if (compress) {
			this.put(serverId, decode(compress).text(3), 'an archive');
			answer(fileOutcomes.ok);
			// The archive is done at once.
			this.send(
				7,
				encode([
					[1, id],
					[2, serverId],
					[3, 100],
					[4, true]
				])
			);
		} else if (extract) {
			// Every archive holds one file.
			const destination = decode(extract).text(2);
			this.put(serverId, destination ? `${destination}/unpacked.txt` : 'unpacked.txt', 'unpacked');
			answer(fileOutcomes.ok);
			this.send(
				7,
				encode([
					[1, id],
					[2, serverId],
					[3, 100],
					[4, true]
				])
			);
		} else {
			answer(fileOutcomes.failed);
		}
	}

	finishImport(serverId: string, note: string): void {
		const made = encode([
			[1, packed.length],
			[4, note]
		]);
		this.send(
			7,
			encode([
				[1, this.imports.get(serverId) ?? ''],
				[2, serverId],
				[3, 100],
				[4, true],
				[6, made]
			])
		);
	}

	/**
	 * The node's part in a move (packing on the old one, unpacking on the new one) and in
	 * copying from another panel.
	 */
	private answerBackup(data: Buffer): void {
		const request = decode(data);
		const [id, serverId] = [request.text(1), request.text(2)];
		this.send(
			6,
			encode([
				[1, id],
				[2, fileOutcomes.ok]
			])
		);
		const job = (more: Field[]) => this.send(7, encode([[1, id], [2, serverId], ...more]));
		if (request.bytes(3)) {
			if (this.holdPacking) job([[3, 50]]);
			else if (this.failPacking) {
				job([
					[4, true],
					[5, this.failPacking]
				]);
			} else {
				const made = encode([
					[1, packed.length],
					[2, createHash('sha256').update(packed).digest()],
					[5, true]
				]);
				job([
					[3, 100],
					[4, true],
					[6, made]
				]);
			}
		} else if (request.bytes(7)) {
			this.imports.set(serverId, id);
			job([[3, 50]]);
			if (!this.holdImports) this.finishImport(serverId, '');
		} else if (request.bytes(4)) {
			job([
				[3, 100],
				[4, true]
			]);
		}
	}

	/** Puts what is at a path into the trash. */
	private discard(serverId: string, gone: string): void {
		if (!this.exists(serverId, gone)) return;
		const files = this.files.get(serverId);
		const taken = this.below(files?.keys(), gone).map((path): [string, StoredFile] => [
			path,
			files!.get(path)!
		]);
		const item = {
			id: randomUUID(),
			path: gone,
			directory: !files?.has(gone),
			files: taken,
			folders: this.below(this.folders.get(serverId)?.values(), gone),
			size: taken.reduce((sum, [, file]) => sum + file.data.length, 0),
			at: Date.now()
		};
		this.trash.set(serverId, [item, ...(this.trash.get(serverId) ?? [])]);
	}

	private folder(serverId: string): Set<string> {
		let folders = this.folders.get(serverId);
		if (!folders) this.folders.set(serverId, (folders = new Set()));
		return folders;
	}

	/** `root` and everything inside it. */
	private below(paths: Iterable<string> | undefined, root: string): string[] {
		return [...(paths ?? [])].filter((path) => path === root || path.startsWith(`${root}/`));
	}

	private exists(serverId: string, path: string): boolean {
		return (
			this.below(this.files.get(serverId)?.keys(), path).length > 0 ||
			this.below(this.folders.get(serverId)?.values(), path).length > 0
		);
	}

	private list(serverId: string, directory: string): Field[] | undefined {
		if (directory !== '' && !this.exists(serverId, directory)) return undefined;
		const prefix = directory === '' ? '' : `${directory}/`;
		const entries = new Map<string, Field[]>();
		const add = (path: string, file?: StoredFile) => {
			if (!path.startsWith(prefix)) return;
			const [name, ...below] = path.slice(prefix.length).split('/');
			const isFile = file !== undefined && below.length === 0;
			entries.set(name, [
				[1, name],
				[2, isFile ? fileKinds.file : fileKinds.directory],
				[4, isFile ? file.data.length : 0],
				[5, file?.at ?? Date.now()]
			]);
		};
		for (const [path, file] of this.files.get(serverId) ?? []) add(path, file);
		for (const path of this.folders.get(serverId) ?? []) add(path);
		return [...entries.values()].map((entry): Field => [4, encode(entry)]);
	}

	/** Carries one file's content on a `Transfer` call of its own. */
	private transfer(data: Buffer): void {
		const open = decode(data);
		const [id, serverId, path] = [open.text(1), open.text(2), open.text(3)];
		const upload = open.bytes(5);
		// The archive of a move, on its way from the old node or to the new one.
		const down = open.bytes(6);
		const up = open.bytes(7);
		const stream = this.session?.request(headers('Transfer'));
		if (!stream) return;
		stream.on('error', () => {});
		const send = (number: number, value: string | Uint8Array) =>
			stream.write(frame(encode([[number, value]])));
		const version = (file: StoredFile) =>
			encode([
				[1, file.version],
				[2, file.data.length]
			]);
		const end = (outcome: number, file?: StoredFile) => {
			const fields: Field[] = [[1, outcome]];
			if (file) fields.push([3, version(file)]);
			send(4, encode(fields));
			stream.end();
		};
		const stored = this.files.get(serverId)?.get(path);
		const parts: Buffer[] = [];
		stream.on(
			'data',
			frames((message) => {
				if (up && decode(message).bytes(4)) end(fileOutcomes.ok);
				if (!upload) return;
				const chunk = decode(message);
				const bytes = chunk.bytes(3);
				const last = chunk.bytes(4);
				if (bytes) parts.push(Buffer.from(bytes));
				if (!last || decode(last).number(1) !== fileOutcomes.ok || this.holdUploads) return;
				const wanted = decode(upload);
				const current = this.files.get(serverId)?.get(path);
				if (wanted.number(1) && current) end(fileOutcomes.exists);
				else if (wanted.has(2) && wanted.text(2) !== current?.version) end(fileOutcomes.changed);
				else {
					this.put(serverId, path, Buffer.concat(parts));
					end(fileOutcomes.ok, this.files.get(serverId)?.get(path));
				}
			})
		);
		send(1, encode([[1, id]]));
		if (upload || up) return;
		if (down) {
			send(
				2,
				encode([
					[1, 'move'],
					[2, packed.length]
				])
			);
			send(3, packed);
			end(fileOutcomes.ok);
			return;
		}
		if (!stored) {
			end(fileOutcomes.notFound);
			return;
		}
		send(2, version(stored));
		for (let at = 0; at < stored.data.length; at += 65536) {
			send(3, stored.data.subarray(at, at + 65536));
		}
		end(fileOutcomes.ok);
	}

	private held(serverId: string): Held {
		let held = this.servers.get(serverId);
		if (!held) {
			held = {
				state: 'created',
				changedAt: Date.now(),
				outOfMemory: false,
				problem: '',
				lines: []
			};
			this.servers.set(serverId, held);
		}
		return held;
	}

	private line(serverId: string, text: string, source: number): void {
		const held = this.held(serverId);
		const line = { seq: (held.lines.at(-1)?.seq ?? 0) + 1, at: Date.now(), source, text };
		held.lines.push(line);
		this.batch(serverId, [line]);
	}

	private status(serverId: string, held: Held): Buffer {
		const fields: Field[] = [
			[1, serverId],
			[2, states[held.state]],
			[3, held.changedAt],
			[6, held.outOfMemory],
			[7, held.problem],
			[8, held.asleep ?? false]
		];
		if (held.startedAt !== undefined) fields.push([4, held.startedAt]);
		if (held.exitCode !== undefined) fields.push([5, held.exitCode]);
		if (held.network) {
			const { id, alias } = held.network;
			fields.push([
				9,
				encode([
					[1, id],
					[2, alias],
					[3, true]
				])
			]);
		}
		return encode(fields);
	}

	private report(
		serverId: string,
		state: State,
		more: { exitCode?: number; problem?: string; asleep?: boolean } = {}
	): void {
		const held = this.held(serverId);
		const live = state === 'starting' || state === 'running' || state === 'stopping';
		Object.assign(held, {
			state,
			changedAt: Date.now(),
			startedAt: live ? (held.startedAt ?? Date.now()) : undefined,
			exitCode: more.exitCode,
			problem: more.problem ?? '',
			asleep: more.asleep ?? false
		});
		this.send(4, this.status(serverId, held));
	}

	private heartbeat(): void {
		const live = [...this.servers].filter(([, held]) => held.startedAt !== undefined);
		const stats = live.map(([id]): Field => [
			4,
			encode([
				[1, id],
				[2, new Double(12.5)],
				[3, 512 * 1024 ** 2],
				[4, 1000],
				[5, 1000],
				[6, 1024 ** 3]
			])
		]);
		this.send(2, encode([[1, new Double(20)], [2, 4 * 1024 ** 3], [3, 20 * 1024 ** 3], ...stats]));
	}

	private async obey(data: Buffer): Promise<void> {
		const command = decode(data);
		const commandId = command.text(1);
		const serverId = command.text(2);
		const kind = command.has(3)
			? 'apply'
			: command.has(4)
				? 'install'
				: command.has(5)
					? powers[command.number(5)]
					: command.has(6)
						? 'input'
						: 'delete';
		const input = kind === 'input' ? command.text(6) : undefined;
		const spec = kind === 'apply' ? specOf(command.bytes(3)!) : undefined;
		this.commands.push({ serverId, kind, input, spec });
		const answer = (outcome: number) =>
			this.send(
				3,
				encode([
					[1, commandId],
					[2, outcome],
					[3, outcome === outcomes.accepted ? '' : 'the test node refused']
				])
			);

		if (kind === 'delete') {
			// Accepted while there is something to remove, then unknown: nothing is left.
			answer(this.servers.delete(serverId) ? outcomes.accepted : outcomes.unknownServer);
			return;
		}
		const held = this.held(serverId);
		const live = held.state === 'starting' || held.state === 'running';
		const allowed =
			kind === 'apply' ||
			kind === 'install' ||
			(kind === 'start' && (held.state === 'offline' || held.state === 'crashed')) ||
			((kind === 'stop' || kind === 'restart' || kind === 'input') && live) ||
			(kind === 'stop' && held.asleep === true) ||
			(kind === 'kill' && (live || held.state === 'stopping'));
		answer(allowed ? outcomes.accepted : outcomes.conflict);
		if (kind === 'apply') {
			// A node joins and leaves at once, and says so.
			const before = JSON.stringify(held.network);
			held.network = spec?.network;
			if (JSON.stringify(held.network) !== before) this.send(4, this.status(serverId, held));
			return;
		}
		if (!allowed) return;

		if (kind === 'input') {
			this.say(serverId, `Ran ${input}`);
			return;
		}
		if (kind === 'install') {
			this.report(serverId, 'installing');
			this.line(serverId, 'Downloading the server', sources.install);
			await pause(300);
			if (!this.holdInstalls) this.finishInstall(serverId);
			return;
		}
		if (kind === 'stop' || kind === 'restart') {
			this.report(serverId, 'stopping');
			await pause(200);
		}
		if (kind === 'stop' || kind === 'restart' || kind === 'kill') {
			this.report(serverId, 'offline', { exitCode: kind === 'kill' ? 137 : 0 });
		}
		if (kind === 'start' || kind === 'restart') {
			await pause(100);
			this.report(serverId, 'starting');
			await pause(200);
			this.say(serverId, readyLine);
			this.report(serverId, 'running');
			this.heartbeat();
		}
	}
}
