// The extension endpoints and `/extension-files/**` are MOCKED here with `page.route`: the pages
// of the panel are real, and so are the sandboxed frames, but no package is read, stored or run.
import type { Frame, Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	notFoundHeading
} from './support/fixtures';
import { mockApi, uuid, type Answer, type Asked } from './support/mock';
import { expect, soon, test } from './support/panel';

const hash = 'a'.repeat(64);

/** A frame that does as the contract says. The test drives it through `ask`. */
const goodPage = `<!doctype html><meta charset="utf-8">
<body style="margin:0;font:13px sans-serif"><p id="out" style="margin:0">waiting</p>
<script>
window.events = [];
window.answers = {};
let count = 0;
addEventListener('message', (message) => {
	if (!message.data || message.data.kurogane !== 1) return;
	window.init = message.data;
	window.port = message.ports[0];
	port.onmessage = (reply) => {
		if (reply.data.event) return events.push(reply.data);
		answers[reply.data.id]?.(reply.data);
	};
	port.postMessage({ ready: true });
	const out = document.getElementById('out');
	out.style.color = message.data.tokens['--text'];
	document.body.style.background = message.data.tokens['--background'];
	out.textContent = 'ready';
});
window.ask = (method, params) =>
	new Promise((resolve) => {
		const id = ++count;
		answers[id] = resolve;
		port.postMessage({ id, method, params });
	});
</script>`;

const pages: Record<string, string> = {
	'good.html': goodPage,
	// Never says that it is ready.
	'silent.html': '<!doctype html><meta charset="utf-8"><p>Nothing happens here</p>'
};

async function serveFiles(page: Page) {
	await page.route(
		(url) => url.pathname.startsWith('/extension-files/'),
		(route) => {
			const name = new URL(route.request().url()).pathname.split('/').pop()!;
			return route.fulfill({
				contentType: 'text/html',
				headers: {
					'content-security-policy':
						"sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'self'",
					'access-control-allow-origin': '*'
				},
				body: pages[name] ?? pages['silent.html']
			});
		}
	);
}

const slot = (
	extension: string,
	kind: string,
	file = 'good.html',
	title: string | null = null
) => ({
	extension,
	name: extension === 'quick-commands' ? 'Quick commands' : 'Status board',
	slot: kind,
	title,
	page: `/extension-files/${hash}/${file}`
});

/** What `GET /servers/{id}/extensions` answers, and what a module answers to a call. */
async function mockServer(
	page: Page,
	items: ReturnType<typeof slot>[],
	actions: unknown[] = []
): Promise<Asked[]> {
	await serveFiles(page);
	return mockApi(page, /^\/servers\/[^/]+\/extensions/, (asked) =>
		asked.method === 'GET'
			? [200, { items, actions }]
			: [200, { result: { echo: asked.body.input, method: asked.body.method } }]
	);
}

const rowFrame = (page: Page) => page.getByTestId('console-extensions').locator('iframe');

/** The frame's own window, once it has been given the port. */
async function inside(page: Page, file = 'good.html'): Promise<Frame> {
	await expect
		.poll(() => page.frames().some((frame) => frame.url().endsWith(file)), soon)
		.toBe(true);
	const frame = page.frames().find((frame) => frame.url().endsWith(file))!;
	await expect(frame.locator('#out')).toHaveText('ready', soon);
	return frame;
}

const ask = (frame: Frame, method: string, params: unknown) =>
	frame.evaluate(([method, params]) => (window as any).ask(method, params), [
		method,
		params
	] as const);

const height = async (page: Page) => (await rowFrame(page).boundingBox())!.height;

test('a frame under the console gets no more than the contract says', async ({ page, fleet }) => {
	const server = await fleet.running();
	const asked = await mockServer(page, [slot('quick-commands', 'console.below')]);
	await page.goto(`/servers/${server.id}`);
	const frame = await inside(page);

	await expect(rowFrame(page)).toHaveAttribute('sandbox', 'allow-scripts');
	await expect(rowFrame(page)).toHaveAttribute('title', 'Quick commands');
	const init = await frame.evaluate(() => (window as any).init);
	expect(Object.keys(init).sort()).toEqual(
		['kurogane', 'person', 'server', 'slot', 'theme', 'tokens'].sort()
	);
	expect(init.slot).toBe('console.below');
	expect(init.server).toEqual({ id: server.id });
	expect(Object.keys(init.person).sort()).toEqual(['permissions', 'username']);
	expect(init.theme).toBe('dark');
	const needed = 'background well surface raised selected border border-subtle border-strong';
	for (const name of `${needed} text text-secondary text-tertiary accent danger`.split(' ')) {
		expect(init.tokens[`--${name}`], name).toBeTruthy();
	}
	expect(JSON.stringify(init)).not.toContain('/api/');

	// What it may not reach: the panel's window, its cookies and storage, and its API.
	const reached = await frame.evaluate(async () => {
		const tries = {
			parent: () => (window.parent.document.title, 'read'),
			cookie: () => document.cookie,
			storage: () => localStorage.length,
			api: () => fetch('/api/v1/auth/session').then(() => 'fetched')
		};
		const found: Record<string, string> = {};
		for (const [name, read] of Object.entries(tries)) {
			try {
				found[name] = `got ${await read()}`;
			} catch {
				found[name] = 'refused';
			}
		}
		return found;
	});
	expect(reached).toEqual({
		parent: 'refused',
		cookie: 'refused',
		storage: 'refused',
		api: 'refused'
	});

	expect(await ask(frame, 'call', { method: 'list', input: { a: 1 } })).toMatchObject({
		ok: { method: 'list', echo: { a: 1 } }
	});
	expect(asked.at(-1)).toMatchObject({
		method: 'POST',
		path: `/servers/${server.id}/extensions/quick-commands/call`,
		body: { method: 'list', input: { a: 1 } }
	});
	// The value itself, not the answer around it, and a refusal in the extension's own words.
	await page.route('**/extensions/quick-commands/call', (route) => {
		const { method } = route.request().postDataJSON();
		if (method !== 'refuse') return route.fulfill({ json: { result: [1, 2] } });
		return route.fulfill({
			status: 422,
			contentType: 'application/problem+json',
			body: JSON.stringify({
				title: 'No',
				status: 422,
				code: 'extension_refused',
				detail: 'That command is not saved.'
			})
		});
	});
	expect((await ask(frame, 'call', { method: 'list' })).ok).toEqual([1, 2]);
	expect(await ask(frame, 'call', { method: 'refuse' })).toMatchObject({
		error: { code: 'extension_refused', message: 'That command is not saved.' }
	});
	const calls = asked.length;
	for (const params of [
		{ method: 7 },
		{ method: 'x'.repeat(65) },
		{ method: 'list', input: 'x'.repeat(200_000) }
	]) {
		expect(await ask(frame, 'call', params)).toMatchObject({ error: { code: 'bad_request' } });
	}
	expect(asked).toHaveLength(calls);
	expect(await ask(frame, 'eval', {})).toMatchObject({ error: { code: 'unknown_method' } });
	expect(await ask(frame, '__proto__', {})).toMatchObject({ error: { code: 'unknown_method' } });
	expect(await ask(frame, 'resize', null)).toMatchObject({ error: { code: 'bad_request' } });

	// The row is never taller than 160 px, whatever is asked.
	expect(await height(page)).toBe(48);
	await ask(frame, 'resize', { height: 1e9 });
	expect(await height(page)).toBe(160);
	await ask(frame, 'resize', { height: -50 });
	expect(await rowFrame(page).evaluate((element) => element.style.height)).toBe('0px');
	expect(await ask(frame, 'resize', { height: '900' })).toMatchObject({
		error: { code: 'bad_request' }
	});
	await ask(frame, 'resize', { height: 60 });

	await ask(frame, 'toast', { text: `<b>bold</b> \u202Eevil ${'long '.repeat(100)}` });
	const toast = page.getByRole('listitem').filter({ hasText: 'Quick commands: <b>bold</b>' });
	await expect(toast).toBeVisible();
	expect(await toast.innerText()).not.toContain('\u202E');
	expect((await toast.innerText()).length).toBeLessThan(260);

	await page.evaluate(() => (document.documentElement.dataset.theme = 'light'));
	await expect.poll(() => frame.evaluate(() => (window as any).events.at(-1)?.theme)).toBe('light');

	await expectNoSidewaysScrolling(page);
});

test('a frame cannot open what is not a web page, or act without a click', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await mockServer(page, [slot('quick-commands', 'console.below')]);
	const opened: string[] = [];
	await page.exposeFunction('noteOpen', (url: string) => opened.push(url));
	await page.addInitScript(() => {
		if (window !== window.top) return;
		window.open = (url, target, features) => {
			(window as any).noteOpen(`${url} ${target} ${features}`);
			return null;
		};
	});
	await page.goto(`/servers/${server.id}`);
	const frame = await inside(page);
	/** A click in the frame, which is what lets it open anything. */
	const open = async (url: unknown) => {
		await rowFrame(page).click();
		return ask(frame, 'open', { url });
	};

	const refused = [
		`/extension-files/${hash}/ui/a.html`,
		'javascript:alert(1)',
		' javascript:alert(1)',
		'JavaScript:alert(1)',
		'data:text/html,x',
		'//evil.example/x',
		'/\\evil.example',
		'\\\\evil.example',
		'/\t/evil.example',
		'java\nscript:alert(1)',
		'relative/path',
		'https:evil.example',
		`https://example.com/${'x'.repeat(3000)}`,
		7
	];
	for (const [index, url] of refused.entries()) {
		// Five may be asked for in ten seconds; a refusal for the address comes after that limit.
		const answer = await open(url);
		expect(answer.error.code, String(url)).toBe(index < 5 ? 'bad_request' : 'rate_limited');
	}
	expect(opened).toEqual([]);

	// A new window of the same page starts counting anew.
	await page.reload();
	const again = await inside(page);
	await rowFrame(page).click();
	expect(await ask(again, 'open', { url: 'https://example.com/a?b=1' })).toHaveProperty('ok');
	expect(await ask(again, 'open', { url: '/account' })).toHaveProperty('ok');
	const origin = new URL(page.url()).origin;
	expect(opened).toEqual([
		'https://example.com/a?b=1 _blank noopener,noreferrer',
		`${origin}/account _blank noopener,noreferrer`
	]);

	// Once the click is spent, nothing more opens by itself: the person is asked. The wait is
	// inside the frame, because what a test runs there counts as a click.
	const late = again.evaluate(
		() =>
			new Promise((resolve) =>
				setTimeout(
					() => resolve((window as any).ask('open', { url: 'https://example.com/' })),
					6000
				)
			)
	);
	expect(await late).toHaveProperty('ok');
	await expect(page.getByRole('button', { name: 'Open link' })).toBeVisible();
	expect(opened).toHaveLength(2);
	await page.getByRole('button', { name: 'Dismiss' }).click();
	await expect(page.getByRole('button', { name: 'Open link' })).toHaveCount(0);
});

test('a flood of messages is refused, and then the frame is closed', async ({ page, fleet }) => {
	const server = await fleet.running();
	const asked = await mockServer(page, [slot('quick-commands', 'console.below')]);
	await page.goto(`/servers/${server.id}`);
	const frame = await inside(page);

	const codes = await frame.evaluate(async () => {
		const sent = Array.from({ length: 60 }, () =>
			(window as any).ask('call', { method: 'list', input: null })
		);
		return (await Promise.all(sent)).map((answer: any) => answer.error?.code ?? 'ok');
	});
	expect(codes.filter((code) => code === 'ok').length).toBeLessThanOrEqual(4);
	expect(codes.filter((code) => code === 'rate_limited').length).toBeGreaterThanOrEqual(56);
	expect(asked.filter((one) => one.method === 'POST').length).toBeLessThanOrEqual(4);

	await frame.evaluate(() => {
		for (let sent = 0; sent < 5000; sent++) (window as any).port.postMessage({ junk: sent });
	});
	await expect(page.getByText('sent too many messages and was closed')).toBeVisible();
	await expect(rowFrame(page)).toHaveCount(0);
});

test('a frame that never answers, or leaves its page, gives way to a notice', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await mockServer(page, [
		slot('quick-commands', 'console.below'),
		slot('status-board', 'console.below', 'silent.html')
	]);
	await page.goto(`/servers/${server.id}`);
	const frame = await inside(page);
	await expect(rowFrame(page)).toHaveCount(2);

	await expect(page.getByText('The extension Status board did not load.')).toBeVisible({
		timeout: 15_000
	});
	await expect(rowFrame(page)).toHaveCount(1);

	// Another document in the same frame gets nothing.
	await frame.evaluate(() => location.assign('silent.html'));
	await expect(
		page.getByText('The extension Quick commands left its page and was closed.')
	).toBeVisible();
	await expect(rowFrame(page)).toHaveCount(0);
});

test('the row is in the console’s own window too, and nowhere when there is none', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await mockServer(page, [slot('quick-commands', 'console.below')]);
	await page.goto(`/servers/${server.id}/console`);
	await inside(page);
	await expect(rowFrame(page)).toBeVisible();
	await expectNoSidewaysScrolling(page);

	await page.unrouteAll({ behavior: 'wait' });
	await mockServer(page, []);
	await page.goto(`/servers/${server.id}`);
	await expect(page.getByRole('textbox', { name: 'Console command' })).toBeVisible();
	await expect(page.getByTestId('console-extensions')).toHaveCount(0);
});

test('a page of an extension is in the server’s menu, for those who have it', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const items = [slot('status-board', 'server.tab', 'good.html', 'Board')];
	await mockServer(page, items);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Board' }).filter({ visible: true }).click();

	await expect(page).toHaveTitle(`${server.name} · Board · Kurogane`);
	await expect(page.getByRole('heading', { level: 2, name: 'Board' })).toBeVisible();
	const frame = await inside(page);
	await expect(page.locator('iframe')).toHaveAttribute('title', 'Board (Status board)');
	await ask(frame, 'resize', { height: 900 });
	expect((await page.locator('iframe').boundingBox())!.height).toBe(900);
	await expectNoSeriousViolations(page);
	await expectNoSidewaysScrolling(page);

	// What the panel does not list for this person does not exist for them.
	items.length = 0;
	await page.goto(`/servers/${server.id}/extensions/status-board`);
	await expect(notFoundHeading(page)).toBeVisible();
});

const manifestSlot = { slot: 'admin.page', page: 'good.html', title: 'Board settings' };

const installed = {
	id: 'status-board',
	// A name that would turn the text around it, shown as it can be read.
	name: 'Status \u202Eboard',
	version: '1.0.0',
	description: 'Shows the state of servers. <img src=x onerror=alert(1)>',
	author: 'Somebody',
	licence: 'MIT',
	grants: ['server.read', 'storage'],
	slots: [manifestSlot],
	actions: [],
	enabled: true,
	last_error: 'the module ran for too long',
	failed_at: '2026-01-05T04:00:00Z',
	settings: { heading: 'Servers', compact: false, rows: 5 },
	setting_fields: [
		{ key: 'heading', label: 'Heading', kind: 'text', default: 'Servers' },
		{ key: 'compact', label: 'Compact', kind: 'boolean', default: false },
		{ key: 'rows', label: 'Rows', kind: 'number', default: 5 }
	],
	hash,
	installed_at: '2026-01-01T00:00:00Z'
};

const inspection = (replaces: string | null) => ({
	id: uuid(7),
	manifest: {
		api: 1,
		id: 'status-board',
		name: 'Status board',
		version: '1.1.0',
		description: 'Shows the state of servers.',
		author: 'Somebody',
		licence: 'MIT',
		grants: ['server.read', 'storage', 'power'],
		events: ['server.crashed'],
		slots: [manifestSlot]
	},
	hash: 'b'.repeat(64),
	replaces,
	new_grants: ['power']
});

async function mockAdmin(page: Page, safeMode = false) {
	await serveFiles(page);
	const list = {
		safe_mode: safeMode,
		installed: [structuredClone(installed)],
		bundled: [
			{
				id: 'quick-commands',
				name: 'Quick commands',
				version: '1.0.0',
				description: 'Buttons under the console.',
				installed_version: null
			}
		]
	};
	await page.route('**/api/v1/admin/extensions/inspect', (route) => {
		const type = route.request().headers()['content-type'];
		expect(type).toBe('application/octet-stream');
		return route.fulfill({ json: inspection('1.0.0') });
	});
	return mockApi(page, /^\/admin\/extensions(?!\/inspect$)/, (asked): Answer => {
		const { method, path, body } = asked;
		if (method === 'GET') return [200, list];
		if (path.endsWith('/inspect')) return [200, inspection(null)];
		if (path.endsWith('/call')) return [200, { result: 'done' }];
		if (method === 'DELETE') {
			list.installed = [];
			return [204];
		}
		if (method === 'PATCH') Object.assign(list.installed[0]!, body);
		else list.installed[0]!.version = '1.1.0';
		return [method === 'POST' ? 201 : 200, list.installed[0]];
	});
}

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));

test('admins see, switch, set up, update and remove extensions', async ({ page, fleet }) => {
	void fleet;
	const asked = await mockAdmin(page);
	await page.goto('/admin/extensions');
	const list = page.getByRole('list', { name: 'Installed' });
	await expect(list).toContainText('Status');
	await expect(list).not.toContainText('\u202E');
	await expect(list).toContainText('<img src=x onerror=alert(1)>');
	await expect(list).toContainText('Keep data of its own');
	await expect(list).toContainText('the module ran for too long');
	await expectNoSeriousViolations(page);
	await expectNoSidewaysScrolling(page);

	await page.getByRole('switch', { name: /turned on/ }).click();
	await expect(list.getByText('Switched off after a failure')).toBeVisible();
	expect(asked.at(-1)).toMatchObject({ method: 'PATCH', body: { enabled: false } });

	await page.getByRole('button', { name: /^Settings of/ }).click();
	await dialog(page).getByLabel('Heading').fill('All servers');
	await dialog(page).getByLabel('Compact').click();
	await dialog(page).getByLabel('Rows').fill('8');
	await dialog(page).getByRole('button', { name: 'Save settings' }).click();
	await expect(dialog(page)).toHaveCount(0);
	expect(asked.at(-1)!.body).toEqual({
		settings: { heading: 'All servers', compact: true, rows: 8 }
	});

	await page.getByLabel('Extension package').setInputFiles({
		name: 'status-board.zip',
		mimeType: 'application/zip',
		buffer: Buffer.from([0x50, 0x4b, 3, 4, 0, 255])
	});
	await expect(dialog(page)).toContainText('Start, stop, restart and kill servers');
	await expect(dialog(page)).toContainText('now 1.0.0');
	await expect(dialog(page).getByRole('listitem').filter({ hasText: 'New' })).toHaveText([
		/Start, stop, restart and kill servers\s+New/
	]);
	await expectNoSeriousViolations(page);
	await dialog(page).getByRole('button', { name: 'Approve and update' }).click();
	await expect(dialog(page)).toHaveCount(0);
	expect(asked.find((one) => one.path === '/admin/extensions' && one.method === 'POST')!.body)
		// Every grant of the package, not only the new ones.
		.toEqual({ inspection: uuid(7), grants: ['server.read', 'storage', 'power'] });

	await page.getByRole('button', { name: 'Install Quick commands' }).click();
	await expect(dialog(page)).toContainText('Approve and install');
	await dialog(page).getByRole('button', { name: 'Cancel' }).click();

	await page.getByRole('button', { name: /^Remove Status/ }).click();
	await dialog(page).getByRole('button', { name: 'Remove extension' }).click();
	await expect(page.getByText('No extensions', { exact: true })).toBeVisible();
});

test('safe mode says that nothing is loaded', async ({ page, fleet }) => {
	void fleet;
	await mockAdmin(page, true);
	await page.goto('/admin/extensions');
	await expect(page.getByText('Safe mode: no extension is loaded')).toBeVisible();
	await expect(page.getByText('Not loaded', { exact: true })).toBeVisible();
	await expect(page.getByRole('link', { name: /^Open/ })).toHaveCount(0);
	await page.goto('/admin/extensions/status-board');
	await expect(page.getByText('Safe mode: no extension is loaded')).toBeVisible();
	await expect(page.locator('iframe')).toHaveCount(0);
});

test('an admin page of an extension is framed, and calls with no server', async ({
	page,
	fleet
}) => {
	void fleet;
	const asked = await mockAdmin(page);
	await page.goto('/admin/extensions');
	await page.getByRole('link', { name: /^Open Board settings/ }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Board settings' })).toBeVisible();
	const frame = await inside(page);
	expect(await frame.evaluate(() => (window as any).init.server)).toBeNull();
	expect(await ask(frame, 'call', { method: 'save', input: 1 })).toMatchObject({ ok: 'done' });
	expect(asked.at(-1)!.path).toBe('/admin/extensions/status-board/call');
});

test('someone who is not an admin finds no extensions page', async ({ page, fleet }) => {
	await fleet.signIn(fleet.user());
	const asked = await mockApi(page, /^\/admin\/extensions/, () => [404, 'not_found']);
	for (const path of ['/admin/extensions', '/admin/extensions/status-board']) {
		await page.goto(path);
		await expect(notFoundHeading(page)).toBeVisible();
	}
	expect(asked).toEqual([]);
});

test('the search finds the extensions page', async ({ page, fleet }) => {
	void fleet;
	test.skip(isPhone(page), 'The shortcut needs a keyboard.');
	await mockAdmin(page);
	await page.goto('/');
	await expect(page.getByRole('heading', { level: 1, name: 'Servers' })).toBeVisible();
	await page.keyboard.press('Control+k');
	await page.getByRole('combobox').fill('Extensions');
	await page.getByRole('option', { name: 'Extensions' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Extensions' })).toBeVisible();
});

test('a schedule can run an action of an extension, and outlives it', async ({ page, fleet }) => {
	const server = await fleet.running();
	await mockServer(
		page,
		[],
		[{ value: 'status-board/refresh', extension_name: 'Status board', title: 'Refresh the board' }]
	);
	const tasks = [
		{ kind: 'extension', value: 'status-board/refresh', delay_seconds: 0 },
		{ kind: 'extension', value: 'gone/thing', delay_seconds: 5 }
	];
	let schedule = {
		id: uuid(1),
		name: 'Board',
		trigger: 'time',
		cron: '0 4 * * *',
		time_zone: 'Etc/UTC',
		conditions: [],
		cooldown_seconds: null,
		runs_per_hour: null,
		held: false,
		enabled: true,
		next_at: '2027-01-05T04:00:00Z',
		last_run: null,
		tasks,
		created_at: '2026-01-01T00:00:00Z'
	};
	const asked = await mockApi(page, /\/schedules(\/|$)/, ({ method, body }) => {
		if (method !== 'GET') schedule = { ...schedule, ...body };
		return [200, method === 'GET' ? [schedule] : schedule];
	});
	await page.goto(`/servers/${server.id}/schedules`);
	const card = page
		.getByRole('listitem')
		.filter({ has: page.getByRole('heading', { level: 3, name: 'Board' }) });
	await expect(card).toContainText('Refresh the board');
	await expect(card).toContainText('gone/thing');
	await expect(card).toContainText('Its extension is off or removed.');

	await page.getByRole('button', { name: 'Edit Board' }).click();
	const fields = dialog(page).getByLabel('Extension action');
	await expect(fields.first()).toHaveValue('status-board/refresh');
	await expect(fields.last()).toHaveValue('gone/thing');
	await expect(fields.last().locator('option:checked')).toHaveText('gone/thing (not available)');
	await dialog(page).getByRole('button', { name: 'Add task' }).click();
	await dialog(page).getByLabel('Action', { exact: true }).last().selectOption('extension');
	await dialog(page).getByRole('button', { name: 'Save changes' }).click();
	await expect(dialog(page)).toHaveCount(0);
	expect(asked.find((one) => one.method !== 'GET')!.body.tasks).toEqual([
		...tasks,
		{ kind: 'extension', value: 'status-board/refresh', delay_seconds: 0 }
	]);
});
