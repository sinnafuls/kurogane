// A Pterodactyl 1.x panel with one node, as far as the panel reads it: three servers, of
// which one is off, one runs without a memory limit and one is suspended.
import { once } from 'node:events';
import { createServer } from 'node:http';
import type { AddressInfo } from 'node:net';

export const apiKey = 'ptlc_SECRETKEY0123456789abcdefghijklmnop';

const image = 'ghcr.io/example/game:latest';
const command = './run --players {{PLAYERS}}';

const one = (attributes: unknown) => ({ object: 'x', attributes });
const list = (items: unknown[]) => ({
	object: 'list',
	data: items.map(one),
	meta: { pagination: { total_pages: 1 } }
});

const players = {
	name: 'Players',
	description: '',
	env_variable: 'PLAYERS',
	default_value: '20',
	user_viewable: true,
	user_editable: true,
	rules: 'required|integer|max:100'
};

const uuid = (n: number) => `0000000${n}-1111-4222-8333-444444444444`;

/** `mark` makes the names and the owner's address a test's own. */
export async function pterodactyl(mark: string) {
	const names = { off: `off-${mark}`, running: `run-${mark}`, suspended: `sus-${mark}` };
	const owner = `own-${mark}`;
	const server = (n: number, name: string, memory: number, suspended: boolean) => ({
		uuid: uuid(n),
		name,
		status: null,
		suspended,
		limits: { memory, disk: 2048, cpu: 100, swap: 0, threads: null },
		feature_limits: { databases: 0, allocations: 1, backups: 1 },
		user: 2,
		node: 1,
		allocation: n,
		nest: 1,
		egg: 5,
		container: { startup_command: command, image },
		relationships: {
			allocations: list([{ id: n, port: 25640 + n, notes: null }]),
			subusers: list([]),
			variables: list([{ ...players, server_value: '32' }])
		}
	});
	const answers = new Map<string, unknown>([
		['/api/client/account', one({ id: 1, admin: true, username: 'boss' })],
		[
			'/api/application/nodes',
			list([{ id: 1, name: 'old-1', fqdn: 'old.example.test', daemon_sftp: 2022 }])
		],
		['/api/application/users', list([{ id: 2, username: owner, email: `${owner}@old.test` }])],
		[
			'/api/application/servers',
			list([
				server(1, names.off, 1024, false),
				server(2, names.running, 0, false),
				server(3, names.suspended, 1024, true)
			])
		],
		[
			'/api/application/nests/1/eggs/5',
			one({
				name: 'Some Game',
				description: 'A game.',
				docker_images: { Game: image },
				startup: command,
				config: {
					files: {},
					startup: { done: 'Ready' },
					stop: 'stop',
					logs: {},
					file_denylist: [],
					extends: null
				},
				script: {
					privileged: false,
					install: 'echo hello',
					entry: 'bash',
					container: 'debian:13',
					extends: null
				},
				relationships: { variables: list([players]) }
			})
		]
	]);
	for (const n of [1, 2, 3]) {
		const under = `/api/client/servers/${uuid(n)}`;
		answers.set(under, one({ egg_features: [] }));
		answers.set(`${under}/resources`, one({ current_state: n === 2 ? 'running' : 'offline' }));
		answers.set(`${under}/schedules`, list([]));
	}

	const http = createServer((request, response) => {
		const answer = answers.get(request.url?.split('?')[0] ?? '');
		response.statusCode = answer ? 200 : 404;
		response.end(answer ? JSON.stringify(answer) : '');
	});
	http.listen(0, '127.0.0.1');
	await once(http, 'listening');
	return {
		url: `http://127.0.0.1:${(http.address() as AddressInfo).port}`,
		names,
		owner,
		close() {
			http.closeAllConnections();
			http.close();
		}
	};
}
