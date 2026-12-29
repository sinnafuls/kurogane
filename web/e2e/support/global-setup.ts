import { spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium } from '@playwright/test';
import { createAdmin, psql } from './backend';
import { adminName, devPages, devUrl, panelPort, panelUrl, vitePort } from './env';
import { enrol } from './two-factor';

const webRoot = fileURLToPath(new URL('../../', import.meta.url));

/** A stranger on one of our ports would answer in place of the server under test. */
async function assertPortFree(port: number): Promise<void> {
	const probe = createServer();
	probe.listen(port, '127.0.0.1');
	await once(probe, 'listening').catch((cause) => {
		throw new Error(`port ${port} is taken; choose another with KUROGANE_E2E_*PORT`, { cause });
	});
	probe.close();
	await once(probe, 'close');
}

interface Server {
	child: ChildProcess;
	output: () => string;
}

function start(command: string, args: string[], env: Record<string, string>): Server {
	const child = spawn(command, args, {
		cwd: webRoot,
		env: { ...process.env, ...env },
		stdio: ['ignore', 'pipe', 'pipe']
	});
	let output = '';
	const keep = (chunk: Buffer) => (output = (output + chunk.toString()).slice(-4000));
	child.stdout?.on('data', keep);
	child.stderr?.on('data', keep);
	child.on('error', (error) => keep(Buffer.from(error.message)));
	return { child, output: () => output };
}

async function ready(server: Server, url: string): Promise<void> {
	const deadline = Date.now() + 60_000;
	for (;;) {
		if (server.child.exitCode !== null) {
			throw new Error(`the server for ${url} exited:\n${server.output()}`);
		}
		const up = await fetch(url).then(
			(reply) => reply.ok,
			() => false
		);
		if (up) return;
		if (Date.now() > deadline) throw new Error(`no answer from ${url}:\n${server.output()}`);
		await new Promise((resolve) => setTimeout(resolve, 100));
	}
}

async function stop({ child }: Server): Promise<void> {
	if (child.exitCode !== null || child.signalCode !== null) return;
	const gone = once(child, 'exit');
	child.kill();
	const force = setTimeout(() => child.kill('SIGKILL'), 5000);
	await gone;
	clearTimeout(force);
}

/** `vite dev` may reload a page while it first bundles dependencies. Get that over with. */
async function warmUpDevPages(): Promise<void> {
	const browser = await chromium.launch();
	try {
		const page = await browser.newPage();
		for (const address of [...devPages, ...devPages]) {
			await page.goto(devUrl + address);
			await page.waitForLoadState('networkidle');
		}
	} finally {
		await browser.close();
	}
}

export default async function globalSetup(): Promise<() => Promise<void>> {
	const serverUrl = process.env.DATABASE_URL;
	if (!serverUrl) throw new Error('set DATABASE_URL to a server where databases may be created');
	const executable = process.platform === 'win32' ? 'kurogane.exe' : 'kurogane';
	const binary = path.resolve(webRoot, process.env.KUROGANE_BIN ?? `../target/debug/${executable}`);
	if (!existsSync(binary)) throw new Error(`no panel binary at ${binary}; set KUROGANE_BIN`);
	if (!existsSync(path.join(webRoot, 'build/200.html'))) throw new Error('run `pnpm build` first');
	await assertPortFree(panelPort);
	await assertPortFree(vitePort);

	const database = `kurogane_e2e_${randomBytes(6).toString('hex')}`;
	psql(serverUrl, `CREATE DATABASE ${database}`);
	const url = new URL(serverUrl);
	url.pathname = `/${database}`;
	process.env.KUROGANE_E2E_BIN = binary;
	process.env.KUROGANE_E2E_DATABASE_URL = url.href;

	const data = mkdtempSync(path.join(tmpdir(), 'kurogane-e2e-'));
	const servers: Server[] = [];
	const teardown = async () => {
		await Promise.all(servers.map(stop));
		psql(serverUrl, `DROP DATABASE IF EXISTS ${database} WITH (FORCE)`);
		rmSync(data, { recursive: true, force: true });
	};
	try {
		createAdmin(adminName);
		const panel = start(binary, ['serve'], {
			DATABASE_URL: url.href,
			KUROGANE_LISTEN: `127.0.0.1:${panelPort}`,
			KUROGANE_PUBLIC_URL: panelUrl,
			// No node connects to this panel, and it must not take a port or write here.
			KUROGANE_NODE_LISTEN: '127.0.0.1:0',
			KUROGANE_DATA_DIR: data,
			// Lets each test send its own client address, and so keep its own rate limit.
			KUROGANE_TRUSTED_PROXIES: '127.0.0.1,::1'
		});
		servers.push(panel);
		await ready(panel, `${panelUrl}/api/v1/health`);
		// Admins have to use two-factor: the admin sets it up once, and the tests that are not
		// about signing in share the session they did it in.
		process.env.KUROGANE_E2E_ADMIN_SESSION = (await enrol(panelUrl, adminName)).session;
		const script = fileURLToPath(new URL('./vite-dev.mjs', import.meta.url));
		const vite = start(process.execPath, [script, String(vitePort), panelUrl], {});
		servers.push(vite);
		await ready(vite, devUrl);
		await warmUpDevPages();
	} catch (error) {
		await teardown();
		throw error;
	}
	return teardown;
}
