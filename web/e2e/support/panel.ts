// A panel of its own for each worker, with nodes and servers, so that the milestone 1 tests keep
// their empty one. It can be restarted, which the shared panel cannot.
import { spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { BrowserContext, Locator, Page } from '@playwright/test';
import { createAdmin, psql } from './backend';
import { adminName, password, workerPortBase } from './env';
import { FakeNode } from './fake-node';
import { expect, freshName, isPhone, test as base } from './fixtures';
import { enrol, useSession } from './two-factor';

export { expect };

/** How long something the panel or a node does in the background may take to show. */
export const soon = { timeout: 15_000 };

export const ports = '25640-25649';
export const publicAddress = '203.0.113.10';
/** What the panel has as the daemon for its nodes. */
export const daemonBuild = 'the daemon of the panel';

export class Panel {
	readonly url: string;
	private child?: ChildProcess;
	private output = '';
	/** The admin's session, from setting two-factor up. Tests share it, so none may end it. */
	adminSession = '';
	private constructor(
		private readonly port: number,
		private readonly nodePort: number,
		readonly databaseUrl: string,
		readonly data: string
	) {
		this.url = `http://localhost:${port}`;
	}

	static async create(slot: number): Promise<Panel> {
		const serverUrl = process.env.DATABASE_URL;
		const binary = process.env.KUROGANE_E2E_BIN;
		if (!serverUrl || !binary) throw new Error('the global setup did not run');
		const database = `kurogane_e2e_${randomBytes(6).toString('hex')}`;
		psql(serverUrl, `CREATE DATABASE ${database}`);
		const url = new URL(serverUrl);
		url.pathname = `/${database}`;
		const port = workerPortBase + 2 * slot;
		const data = mkdtempSync(path.join(tmpdir(), 'kurogane-e2e-'));
		const panel = new Panel(port, port + 1, url.href, data);
		mkdirSync(panel.daemons);
		writeFileSync(path.join(panel.daemons, 'akagane-x86_64'), daemonBuild);
		createAdmin(adminName, url.href);
		await panel.start();
		panel.adminSession = (await enrol(panel.url, adminName)).session;
		return panel;
	}

	private get daemons(): string {
		return `${this.data}-daemons`;
	}

	async start(): Promise<void> {
		this.output = '';
		const child = spawn(process.env.KUROGANE_E2E_BIN ?? '', ['serve'], {
			env: {
				...process.env,
				DATABASE_URL: this.databaseUrl,
				KUROGANE_LISTEN: `127.0.0.1:${this.port}`,
				KUROGANE_PUBLIC_URL: this.url,
				KUROGANE_NODE_LISTEN: `127.0.0.1:${this.nodePort}`,
				KUROGANE_DATA_DIR: this.data,
				KUROGANE_DAEMON_DIR: this.daemons,
				// Where tools/e2e.sh puts the extensions that ship with the panel.
				KUROGANE_EXTENSIONS_DIR:
					process.env.KUROGANE_EXTENSIONS_DIR ??
					fileURLToPath(new URL('../../../target/extensions', import.meta.url)),
				KUROGANE_TRUSTED_PROXIES: '127.0.0.1,::1'
			},
			stdio: ['ignore', 'pipe', 'pipe']
		});
		const keep = (chunk: Buffer) => (this.output = (this.output + chunk).slice(-4000));
		child.stdout?.on('data', keep);
		child.stderr?.on('data', keep);
		this.child = child;
		const deadline = Date.now() + 60_000;
		for (;;) {
			if (child.exitCode !== null) throw new Error(`the panel exited:\n${this.output}`);
			const up = await fetch(`${this.url}/api/v1/health`).then(
				(reply) => reply.ok,
				() => false
			);
			if (up) return;
			if (Date.now() > deadline) throw new Error(`the panel does not answer:\n${this.output}`);
			await new Promise((resolve) => setTimeout(resolve, 100));
		}
	}

	async stop(): Promise<void> {
		const child = this.child;
		if (!child || child.exitCode !== null || child.signalCode !== null) return;
		const gone = once(child, 'exit');
		child.kill();
		const force = setTimeout(() => child.kill('SIGKILL'), 5000);
		await gone;
		clearTimeout(force);
	}

	async remove(): Promise<void> {
		await this.stop();
		const database = new URL(this.databaseUrl).pathname.slice(1);
		psql(process.env.DATABASE_URL ?? '', `DROP DATABASE IF EXISTS ${database} WITH (FORCE)`);
		rmSync(this.data, { recursive: true, force: true });
		rmSync(this.daemons, { recursive: true, force: true });
	}
}

export interface TestNode {
	id: string;
	name: string;
	fake: FakeNode;
}

export interface TestServer {
	id: string;
	name: string;
	address: string;
	node: TestNode;
}

/** What a test sets up, through the API as the signed-in admin. */
export class Fleet {
	private readonly connected: FakeNode[] = [];

	constructor(
		private readonly page: Page,
		readonly panel: Panel
	) {}

	async signIn(login = adminName): Promise<void> {
		// Signing in ends the session a browser holds, and the admin's is shared by the tests.
		await this.page.context().clearCookies();
		// The admin has two-factor on, and a code cannot be spent for every test.
		if (login === adminName) return useSession(this.page, this.panel.adminSession);
		const reply = await this.page.request.post(`${this.panel.url}/api/v1/auth/login`, {
			headers: { origin: this.panel.url },
			data: { login, password }
		});
		expect(reply.status(), await reply.text()).toBe(200);
	}

	/** An account that is not an admin, with the same password. */
	user(): string {
		const name = freshName('user');
		psql(
			this.panel.databaseUrl,
			`INSERT INTO users (id, username, email, password_hash, is_admin)
			SELECT gen_random_uuid(), '${name}', '${name}@example.test', password_hash, false
			FROM users WHERE username = '${adminName}'`
		);
		return name;
	}

	give(server: TestServer, username: string): void {
		psql(
			this.panel.databaseUrl,
			`UPDATE servers SET owner_id = (SELECT id FROM users WHERE username = '${username}')
			WHERE id = '${server.id}'`
		);
	}

	async get<T = any>(path: string): Promise<T> {
		const reply = await this.page.request.get(`${this.panel.url}/api/v1${path}`);
		expect(reply.status(), `GET ${path}: ${await reply.text()}`).toBe(200);
		return reply.json();
	}

	async post<T = any>(path: string, data: unknown, status: number): Promise<T> {
		const reply = await this.page.request.post(`${this.panel.url}/api/v1${path}`, {
			headers: { origin: this.panel.url },
			data
		});
		const body = await reply.text();
		expect(reply.status(), `POST ${path}: ${body}`).toBe(status);
		// Adding ports is answered without a body.
		return body === '' ? (undefined as T) : JSON.parse(body);
	}

	/** Adds someone to a server. */
	async share(server: TestServer, login: string, permissions: string[]) {
		const path = `/servers/${server.id}/members`;
		return this.post<{ user_id: string }>(path, { login, permissions }, 201);
	}

	/** What the panel says someone on this server may do. */
	async permissions(server: TestServer, username: string): Promise<string[]> {
		const members = await this.get<any[]>(`/servers/${server.id}/members`);
		return members.find((member) => member.username === username)?.permissions;
	}

	async delete(path: string): Promise<void> {
		const reply = await this.page.request.delete(`${this.panel.url}/api/v1${path}`, {
			headers: { origin: this.panel.url }
		});
		expect(reply.status(), `DELETE ${path}: ${await reply.text()}`).toBe(204);
	}

	/** A power action, which is answered without a body. */
	async power(server: TestServer, action: 'start' | 'stop' | 'restart' | 'kill'): Promise<void> {
		const reply = await this.page.request.post(
			`${this.panel.url}/api/v1/servers/${server.id}/power`,
			{ headers: { origin: this.panel.url }, data: { action } }
		);
		expect(reply.status(), `${action}: ${await reply.text()}`).toBe(202);
	}

	/** A node that has never enrolled. */
	async pendingNode(name = freshName('node')) {
		return this.post('/admin/nodes', { name, public_address: publicAddress }, 201);
	}

	/** Enrols a fake node with a token, connects it and remembers to disconnect it. */
	async enroll(token: string, panelAddress: string): Promise<FakeNode> {
		const fake = await FakeNode.enroll(token, panelAddress);
		this.connected.push(fake);
		await fake.connect();
		return fake;
	}

	/** An enrolled, connected node with ports. */
	async node(): Promise<TestNode> {
		const name = freshName('node');
		const { node, enrollment } = await this.pendingNode(name);
		await this.post(`/admin/nodes/${node.id}/allocations`, { ip: '127.0.0.1', ports }, 201);
		const fake = await this.enroll(enrollment.token, enrollment.panel_address);
		return { id: node.id, name, fake };
	}

	/** Creates a server without waiting for anything, from Paper unless a template is named. */
	async create(
		node: TestNode,
		name = freshName('smp'),
		templateId?: string,
		// A template that was named may not ask for the EULA.
		variables: Record<string, string> = templateId ? {} : { EULA: 'true' }
	): Promise<TestServer> {
		const paper = async () =>
			(await this.get('/admin/templates?limit=100')).items.find(
				(item: any) => item.slug === 'minecraft-paper'
			).id;
		const gigabyte = 1024 ** 3;
		const { server } = await this.post(
			'/servers',
			{
				name,
				template_id: templateId ?? (await paper()),
				node_id: node.id,
				limits: { memory_bytes: 2 * gigabyte, cpu_percent: 200, disk_bytes: 10 * gigabyte },
				variables
			},
			202
		);
		return { id: server.id, name, address: server.address, node };
	}

	async state(server: TestServer, state: string): Promise<void> {
		await expect
			.poll(async () => (await this.get(`/servers/${server.id}`)).status.state, soon)
			.toBe(state);
	}

	async running(node?: TestNode, templateId?: string): Promise<TestServer> {
		const server = await this.create(node ?? (await this.node()), undefined, templateId);
		await this.state(server, 'running');
		return server;
	}

	close(): void {
		for (const node of this.connected) node.disconnect();
	}
}

/** Another person, signed in, in a browser of their own. */
export type Another = (login: string) => Promise<Page>;

export const test = base.extend<{ fleet: Fleet; another: Another }, { panel: Panel }>({
	panel: [
		async ({}, use, worker) => {
			const panel = await Panel.create(worker.parallelIndex);
			await use(panel);
			await panel.remove();
		},
		{ scope: 'worker', timeout: 90_000 }
	],
	baseURL: async ({ panel }, use) => {
		await use(panel.url);
	},
	fleet: async ({ page, panel }, use) => {
		const fleet = new Fleet(page, panel);
		await fleet.signIn();
		await use(fleet);
		fleet.close();
	},
	another: async ({ browser, panel }, use) => {
		const contexts: BrowserContext[] = [];
		await use(async (login) => {
			const context = await browser.newContext();
			contexts.push(context);
			const page = await context.newPage();
			await new Fleet(page, panel).signIn(login);
			return page;
		});
		await Promise.all(contexts.map((context) => context.close()));
	}
});

/** A refusal as the panel words one, for `route.fulfill`. */
export function problem(status: number, code: string, headers: Record<string, string> = {}) {
	return {
		status,
		headers: { 'content-type': 'application/problem+json', ...headers },
		body: JSON.stringify({ type: `urn:kurogane:problem:${code}`, title: 'No', status, code })
	};
}

/** Visible text that is exactly this, such as a state. */
export const shown = (page: Page, text: string) =>
	page.getByText(text, { exact: true }).filter({ visible: true }).first();

export const expectState = (page: Page, label: string) =>
	expect(shown(page, label)).toBeVisible(soon);

/** A server in the list: a table row on wide screens, a list item on phones. */
export const listEntry = (page: Page, name: string): Locator =>
	page.getByRole(isPhone(page) ? 'listitem' : 'row').filter({ hasText: name });

/** The server's page, reached as a person would reach it. */
export async function openServer(page: Page, server: TestServer): Promise<void> {
	await page.goto('/');
	await listEntry(page, server.name)
		.getByRole('link', { name: new RegExp(server.name) })
		.click();
	await expect(page.getByRole('heading', { level: 1, name: server.name })).toBeVisible();
}

export const consoleLog = (page: Page) => page.getByRole('log', { name: 'Live output' });
export const commandField = (page: Page) => page.getByRole('textbox', { name: 'Console command' });
export const powerButton = (page: Page, name: 'Start' | 'Stop' | 'Restart') =>
	page.getByRole('button', { name, exact: true });

export async function tabUntil(page: Page, target: Locator): Promise<void> {
	await expect(target).toBeVisible();
	for (let presses = 0; presses < 150; presses++) {
		if (await target.evaluate((element) => element === document.activeElement)) return;
		await page.keyboard.press('Tab');
	}
	await expect(target, 'not reachable with Tab').toBeFocused();
}
