import { createHash } from 'node:crypto';
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	isPhone,
	notFoundHeading,
	openMenuButton
} from './support/fixtures';
import {
	daemonBuild,
	expect,
	listEntry,
	openServer,
	publicAddress,
	soon,
	tabUntil,
	test,
	type Fleet
} from './support/panel';

const addNode = (page: Page) => page.getByRole('link', { name: 'Add node' });
const addHeading = (page: Page) => page.getByRole('heading', { level: 1, name: 'Add node' });
/** The step that shows the token, on the page that adds a node or on the node's own. */
const enrollStep = (page: Page, name: string | RegExp = /^(Enroll .*|Enrollment)$/) =>
	page.getByRole('region', { name });
const enrollHeading = (page: Page, name: string) =>
	page.getByRole('heading', { level: 2, name: `Enroll ${name}` });
const nameField = (page: Page) => page.getByLabel('Name', { exact: true });
const addressField = (page: Page) => page.getByLabel('Public address');
const leaveQuestion = (page: Page) => page.getByRole('alertdialog');
const backToNodes = (page: Page) => page.getByRole('link', { name: 'Back to nodes' });
const saveChanges = (page: Page) => page.getByRole('button', { name: 'Save changes' });
const createNode = (page: Page) => page.getByRole('button', { name: 'Create node' });
const waiting = (page: Page) => page.getByText('Waiting for the node to connect');

/** A node in the list, whatever its layout. */
const nodeEntry = (page: Page, name: string) =>
	page
		.getByRole('row')
		.or(page.getByRole('listitem'))
		.filter({ hasText: name })
		.filter({ visible: true })
		.first();

async function openNodes(page: Page): Promise<void> {
	await page.goto('/');
	if (isPhone(page)) await openMenuButton(page).click();
	await page.getByRole('link', { name: 'Nodes' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Nodes' })).toBeVisible();
}

/** From a page that would ask before being left. */
async function openNodesAgain(page: Page): Promise<void> {
	page.once('dialog', (dialog) => void dialog.accept());
	await openNodes(page);
}

interface Shown {
	name: string;
	token: string;
	command: string;
	panelAddress: string;
}

/** Fills the form and returns what the panel answered, which the token step must show. */
async function addThroughPage(page: Page, name = freshName('node')): Promise<Shown> {
	await addNode(page).click();
	await nameField(page).fill(name);
	await addressField(page).fill(publicAddress);
	const answer = page.waitForResponse(
		(reply) => reply.url().endsWith('/api/v1/admin/nodes') && reply.request().method() === 'POST'
	);
	await createNode(page).click();
	const { enrollment } = await (await answer).json();
	await expect(enrollHeading(page, name)).toBeVisible();
	return {
		name,
		token: enrollment.token,
		panelAddress: enrollment.panel_address,
		command: `akagane enroll --panel ${enrollment.panel_address} --token-stdin`
	};
}

async function expectTokenGone(page: Page, token: string): Promise<void> {
	await expect(page.getByText(token)).toHaveCount(0);
	const kept = await page.evaluate(() =>
		JSON.stringify([document.body.innerHTML, { ...localStorage }, { ...sessionStorage }])
	);
	expect(kept).not.toContain(token);
}

test('the nodes page lists each node with its state and keeps up', async ({ page, fleet }) => {
	// A lost node counts as offline only after 30 seconds without a heartbeat.
	test.setTimeout(90_000);
	const node = await fleet.node();
	const pending = (await fleet.pendingNode()).node;

	await openNodes(page);

	const entry = nodeEntry(page, node.name);
	await expect(entry).toContainText('Online', soon);
	await expect(entry).toContainText(publicAddress);
	await expect(nodeEntry(page, pending.name)).toContainText(/Pending|Not enrolled/);

	node.fake.disconnect();
	await expect(entry).toContainText('Offline', { timeout: 45_000 });
});

test('adding a node shows a command without the token, and the token beside it', async ({
	page,
	fleet,
	context
}) => {
	await context.grantPermissions(['clipboard-read', 'clipboard-write']);
	await openNodes(page);

	const added = await addThroughPage(page);

	const step = enrollStep(page);
	await expect(step.getByText(added.command, { exact: true })).toBeVisible();
	await expect(step.getByText(added.token, { exact: true })).toBeVisible();
	for (const text of await step.getByText(/akagane enroll/).allTextContents()) {
		expect(text).not.toContain(added.token);
	}
	await expect(waiting(page)).toBeVisible();
	const copy = step.getByRole('button', { name: /copy/i });
	await expect(copy).toHaveCount(2);
	const copied: string[] = [];
	for (const button of await copy.all()) {
		await button.click();
		copied.push(await page.evaluate(() => navigator.clipboard.readText()));
	}
	expect(copied.sort()).toEqual([added.command, added.token].sort());

	await fleet.enroll(added.token, added.panelAddress);

	await expect(page.getByText(`${added.name} is connected`)).toBeVisible(soon);
	await page.getByRole('link', { name: 'Open node' }).click();
	// A connected node has nothing left to lose, so nothing is asked.
	await expect(page.getByRole('heading', { level: 1, name: added.name })).toBeVisible();
	await expect(leaveQuestion(page)).toHaveCount(0);
	await expectTokenGone(page, added.token);
	await openNodes(page);
	await expect(nodeEntry(page, added.name)).toContainText('Online', soon);
});

test('an empty form shows an error beside each field', async ({ page, fleet }) => {
	const before = (await fleet.get('/admin/nodes?limit=100')).items.length;
	await openNodes(page);
	await addNode(page).click();

	await createNode(page).click();

	for (const field of [nameField(page), addressField(page)]) {
		await expect(field).toHaveAttribute('aria-invalid', 'true');
		await expect(field).toHaveAccessibleDescription(/\S/);
	}
	expect((await fleet.get('/admin/nodes?limit=100')).items).toHaveLength(before);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('a taken name is reported beside Name', async ({ page, fleet }) => {
	const taken = (await fleet.pendingNode()).node.name;
	await openNodes(page);
	await addNode(page).click();
	await nameField(page).fill(taken.toUpperCase());
	await addressField(page).fill(publicAddress);

	await createNode(page).click();

	await expect(nameField(page)).toHaveAttribute('aria-invalid', 'true');
	await expect(nameField(page)).toHaveAccessibleDescription(/\S/);
	await expect(addressField(page)).not.toHaveAttribute('aria-invalid', 'true');
	await expect(addHeading(page)).toBeVisible();
});

test('Cancel leaves the form and creates nothing', async ({ page, fleet }) => {
	const before = (await fleet.get('/admin/nodes?limit=100')).items.length;
	await openNodes(page);
	await addNode(page).click();
	await nameField(page).fill('never');

	await page.getByRole('link', { name: 'Cancel' }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'Nodes' })).toBeVisible();
	await expect(leaveQuestion(page)).toHaveCount(0);
	expect((await fleet.get('/admin/nodes?limit=100')).items).toHaveLength(before);
});

test('leaving the token step asks first, and leaving forgets the token', async ({
	page,
	fleet
}) => {
	void fleet;
	await openNodes(page);
	const added = await addThroughPage(page);
	expect(page.url()).toMatch(/\/admin\/nodes\/new$/);
	expect(await page.evaluate(() => JSON.stringify(history.state))).not.toContain(added.token);

	await page.mouse.click(4, 4);
	await expect(waiting(page)).toBeVisible();
	await backToNodes(page).click();
	await leaveQuestion(page).getByRole('button', { name: 'Stay' }).click();
	await expect(leaveQuestion(page)).toHaveCount(0);
	await expect(enrollStep(page).getByText(added.token)).toBeVisible();

	// Closing or reloading the tab gets the browser's own question.
	const asked = page.waitForEvent('dialog');
	void page.evaluate(() => location.reload());
	const question = await asked;
	expect(question.type()).toBe('beforeunload');
	await question.dismiss();
	await expect(enrollStep(page).getByText(added.token)).toBeVisible();

	await backToNodes(page).click();
	await leaveQuestion(page).getByRole('button', { name: 'Leave' }).click();

	await expect(nodeEntry(page, added.name)).toBeVisible();
	await expectTokenGone(page, added.token);
	await page.goBack();
	await expect(addHeading(page)).toBeVisible();
	await expect(createNode(page)).toBeVisible();
	await expectTokenGone(page, added.token);
});

test('the token step stops asking about the node while the tab is hidden', async ({
	page,
	fleet
}) => {
	void fleet;
	await openNodes(page);
	let asked = 0;
	page.on('request', (request) => {
		if (/\/api\/v1\/admin\/nodes\/[^/?]+$/.test(request.url())) asked++;
	});
	await addThroughPage(page);
	await expect.poll(() => asked, soon).toBeGreaterThan(0);

	const hide = (hidden: boolean) =>
		page.evaluate((value) => {
			Object.defineProperty(document, 'hidden', { configurable: true, get: () => value });
			document.dispatchEvent(new Event('visibilitychange'));
		}, hidden);
	await hide(true);
	const before = asked;
	// Longer than two rounds of asking: nothing else shows that none happen.
	await page.waitForTimeout(4500);
	expect(asked).toBe(before);
	await hide(false);
	await expect.poll(() => asked, soon).toBeGreaterThan(before);
});

test('an expired token is replaced by a new one', async ({ page, fleet }) => {
	void fleet;
	await page.clock.install();
	await openNodes(page);
	const added = await addThroughPage(page);
	await expect(waiting(page)).toBeVisible();

	await page.clock.fastForward('16:00');

	const renew = enrollStep(page).getByRole('button', { name: 'New token' });
	await expect(renew).toBeVisible();
	await expect(waiting(page)).toBeHidden();
	// The panel's clock did not move, so the new token would look expired to a browser ahead of it.
	await page.clock.setSystemTime(new Date());
	await renew.click();
	await expect(waiting(page)).toBeVisible();
	await expect(enrollStep(page).getByText(added.token)).toHaveCount(0);
	await expect(enrollStep(page).getByText(/^kgn_/)).toBeVisible();
});

test('a node that is not enrolled offers a new token', async ({ page, fleet }) => {
	const { node, enrollment } = await fleet.pendingNode();
	await openNodes(page);

	await nodeEntry(page, node.name)
		.getByRole('button', { name: `Actions for ${node.name}` })
		.click();
	await page.getByRole('menuitem', { name: 'New token' }).click();

	await expect(page.getByRole('heading', { level: 1, name: node.name })).toBeVisible();
	// Arriving makes no token: the one made with the node still works until one is asked for.
	const step = enrollStep(page, 'Enrollment');
	await expect(step.getByText(/^kgn_/)).toHaveCount(0);
	await step.getByRole('button', { name: 'New token' }).click();
	const token = step.getByText(/^kgn_[0-9a-f]{64}_[0-9a-f]{64}$/);
	await expect(token).toBeVisible();
	await expect(token).not.toHaveText(enrollment.token);
	const fresh = (await token.textContent()) ?? '';
	await fleet.enroll(fresh, enrollment.panel_address);
	await expect(page.getByText(`${node.name} is connected`)).toBeVisible(soon);
});

test('a node can be added with the keyboard alone', async ({ page, fleet }) => {
	await openNodes(page);
	const name = freshName('keyboard');

	await tabUntil(page, addNode(page));
	await page.keyboard.press('Enter');
	await tabUntil(page, nameField(page));
	await page.keyboard.type(name);
	await tabUntil(page, addressField(page));
	await page.keyboard.type(publicAddress);
	await page.keyboard.press('Enter');

	await expect(enrollHeading(page, name)).toBeFocused();
	await tabUntil(page, page.getByRole('button', { name: 'Copy command' }));
	await tabUntil(page, page.getByRole('button', { name: 'Copy token' }));
	await tabUntil(page, backToNodes(page));
	await page.keyboard.press('Enter');
	await expect(leaveQuestion(page)).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(leaveQuestion(page)).toHaveCount(0);
	await expect(backToNodes(page)).toBeFocused();
	expect(
		(await fleet.get('/admin/nodes?limit=100')).items.map((node: { name: string }) => node.name)
	).toContain(name);
});

test('the nodes pages fit and pass the accessibility check', async ({ page, fleet }) => {
	await fleet.node();
	const long = `${'n'.repeat(50)}-${freshName('x')}`.slice(0, 64);
	await fleet.pendingNode(long);
	await openNodes(page);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.getByRole('link', { name: long }).filter({ visible: true }).click();
	await expect(page.getByRole('heading', { level: 1, name: long })).toBeVisible();
	await enrollStep(page).getByRole('button', { name: 'New token' }).click();
	await expect(waiting(page)).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await openNodesAgain(page);
	await addNode(page).click();
	await expect(addHeading(page)).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await page.getByRole('link', { name: 'Cancel' }).click();

	await addThroughPage(page);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('the actions of every node are in view from 1280 up, whatever the sidebar does', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	await page.setViewportSize({ width: 1280, height: 800 });
	await openNodes(page);
	const actions = page
		.getByRole('button', { name: `Actions for ${node.name}` })
		.filter({ visible: true });
	const layouts = new Set<string>();

	for (const sidebar of ['Collapse sidebar', 'Expand sidebar']) {
		for (const width of [1280, 1300, 1340, 1380, 1440]) {
			await page.setViewportSize({ width, height: 800 });
			await expect(actions, `${width} px`).toHaveCount(1);
			await expect(actions, `${width} px`).toBeInViewport({ ratio: 1 });
			// A table that is there fits: nothing in it has to be scrolled to.
			const overflow = await page
				.locator('[data-slot="table-container"]')
				.evaluateAll((frames) => frames.map((frame) => frame.scrollWidth - frame.clientWidth));
			expect(
				overflow.filter((extra) => extra > 0),
				`${width} px`
			).toEqual([]);
			layouts.add(overflow.length > 0 ? 'table' : 'cards');
			await expectNoSidewaysScrolling(page);
		}
		await page.getByRole('button', { name: sidebar }).click();
	}
	// Both layouts were met on the way, so neither was passed by accident.
	expect([...layouts].sort()).toEqual(['cards', 'table']);
});

test('an error in the Add node form goes when its field changes', async ({ page, fleet }) => {
	void fleet;
	await openNodes(page);
	await addNode(page).click();
	await createNode(page).click();
	for (const field of [nameField(page), addressField(page)]) {
		await expect(field).toHaveAttribute('aria-invalid', 'true');
	}
	// The hint stays where it is, above the error, as in the form that creates a server.
	const hint = page.getByText(/The host name or IP address players connect to/);
	const error = page.getByText('Enter the address players connect to.');
	expect((await hint.boundingBox())?.y).toBeLessThan((await error.boundingBox())?.y ?? 0);

	await nameField(page).fill('n');

	await expect(nameField(page)).not.toHaveAttribute('aria-invalid', 'true');
	await expect(nameField(page)).toHaveAccessibleDescription('');
	await expect(addressField(page)).toHaveAttribute('aria-invalid', 'true');
	await addressField(page).fill('h');
	await expect(addressField(page)).not.toHaveAttribute('aria-invalid', 'true');
	await expect(error).toHaveCount(0);
	await expect(hint).toBeVisible();
});

/** The addresses an admin reaches by following links, which a user then types. */
async function adminAddresses(page: Page, fleet: Fleet) {
	const server = await fleet.running();
	await openNodes(page);
	const nodes = page.url();
	await addNode(page).click();
	await expect(addHeading(page)).toBeVisible();
	const add = page.url();
	await openNodes(page);
	await page.getByRole('link', { name: server.node.name }).filter({ visible: true }).click();
	await expect(saveChanges(page)).toBeVisible();
	const node = page.url();
	await page.goto('/');
	await page.getByRole('link', { name: 'New server' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'New server' })).toBeVisible();
	const create = page.url();
	await openServer(page, server);
	return { server, nodes, add, node, create, console: page.url() };
}

test('someone who is not an admin sees none of the admin pages', async ({ page, fleet }) => {
	const admin = await adminAddresses(page, fleet);
	const own = await fleet.running(admin.server.node);
	const user = fleet.user();
	fleet.give(own, user);
	await fleet.signIn(user);

	await page.goto('/');
	await expect(listEntry(page, own.name)).toBeVisible();
	await expect(page.getByText(admin.server.name)).toHaveCount(0);
	await expect(page.getByRole('link', { name: 'New server' })).toHaveCount(0);
	if (isPhone(page)) await openMenuButton(page).click();
	await expect(page.getByRole('link', { name: 'Servers' }).first()).toBeVisible();
	await expect(page.getByRole('link', { name: 'Nodes' })).toHaveCount(0);

	for (const address of [admin.nodes, admin.add, admin.node, admin.create]) {
		await page.goto(address);
		await expect(notFoundHeading(page)).toBeVisible();
		await expect(addNode(page)).toHaveCount(0);
		await expect(createNode(page)).toHaveCount(0);
		await expect(saveChanges(page)).toHaveCount(0);
		await expect(page.getByText(admin.server.node.name)).toHaveCount(0);
	}
	await page.goto(admin.console);
	await page.waitForLoadState('networkidle');
	await expect(page.getByText(admin.server.name)).toHaveCount(0);
	await expect(page.getByRole('button', { name: 'Start', exact: true })).toHaveCount(0);

	await openServer(page, own);
	await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeVisible();
});

test('editing a node changes the address its servers show', async ({ page, fleet }) => {
	const node = await fleet.node();
	const server = await fleet.create(node);
	// Not a round number of the gigabytes the dialog shows, and not to be rounded to one.
	const exact = 8 * 1024 ** 3 + 1;
	const patched = await page.request.patch(`/api/v1/admin/nodes/${node.id}`, {
		headers: { origin: new URL(fleet.panel.url).origin },
		data: { memory_limit_bytes: exact }
	});
	expect(patched.status()).toBe(200);

	await openNodes(page);
	const menu = page.getByRole('button', { name: `Actions for ${node.name}` });
	await menu.filter({ visible: true }).click();
	await page.getByRole('menuitem', { name: 'Edit' }).click();
	const main = page.getByRole('main');
	await expect(main.getByLabel('Memory limit (GB)')).toHaveValue('8');
	await expect(main).toContainText('2 GB given to servers now.');
	await expect(main).toContainText('10 GB given to servers now.');
	await expect(saveChanges(page)).toBeDisabled();

	const ip = main.getByLabel('IP shown for servers (optional)');
	const disk = main.getByLabel('Disk limit (GB)');
	await ip.fill('play.example.com');
	await saveChanges(page).click();
	await expect(ip).toHaveAttribute('aria-invalid', 'true');
	await expect(main).toContainText('Enter an IPv4 or IPv6 address.');
	await ip.fill('198.51.100.9');
	await disk.fill('lots');
	await saveChanges(page).click();
	await expect(disk).toHaveAttribute('aria-invalid', 'true');
	await disk.fill('100');
	await main.getByLabel('Public address').fill('node.example.com');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await saveChanges(page).click();
	await expect(saveChanges(page)).toBeDisabled();
	await expect(main).not.toContainText('Unsaved changes');
	await openNodes(page);
	await expect(nodeEntry(page, node.name)).toContainText('node.example.com');
	expect(await fleet.get(`/admin/nodes/${node.id}`)).toMatchObject({
		public_ip: '198.51.100.9',
		memory_limit_bytes: exact,
		disk_limit_bytes: 100 * 1024 ** 3
	});

	await page.goto('/');
	const port = server.address.slice(server.address.lastIndexOf(':'));
	const address = `198.51.100.9${port}`;
	// A phone's list has no room for the address, so it is read on the server's page.
	if (isPhone(page)) {
		await openServer(page, { ...server, address });
		await expect(page.getByText(address).filter({ visible: true })).toBeVisible();
	} else await expect(listEntry(page, server.name)).toContainText(address);
});

test('the page of a node opens from its name in the list and says what the machine is', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	await openNodes(page);

	await page.getByRole('link', { name: node.name }).filter({ visible: true }).click();

	await expect(page.getByRole('heading', { level: 1, name: node.name })).toBeVisible();
	await expect(page).toHaveURL(new RegExp(`/admin/nodes/${node.id}$`));
	await expect(page).toHaveTitle(`${node.name} · Nodes · Kurogane`);
	for (const heading of ['General', 'Addresses', 'Limits', 'About this node']) {
		await expect(page.getByRole('heading', { level: 2, name: heading })).toBeVisible();
	}
	await expect(page.getByRole('region', { name: 'About this node' })).toContainText('Online', soon);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('a poll does not overwrite what is being typed', async ({ page, fleet }) => {
	const node = await fleet.node();
	await page.goto(`/admin/nodes/${node.id}`);
	await expect(nameField(page)).toHaveValue(node.name);
	const typed = freshName('typed');
	await nameField(page).fill(typed);
	// The cursor is in a field that has not been typed in.
	await addressField(page).focus();

	// Someone else changes the node meanwhile.
	const patched = await page.request.patch(`/api/v1/admin/nodes/${node.id}`, {
		headers: { origin: new URL(fleet.panel.url).origin },
		data: {
			name: freshName('other'),
			public_address: 'other.example.com',
			public_ip: '203.0.113.7'
		}
	});
	expect(patched.status()).toBe(200);
	const ip = page.getByLabel('IP shown for servers (optional)');
	await expect(ip).toHaveValue('203.0.113.7', soon);

	await expect(nameField(page)).toHaveValue(typed);
	await expect(addressField(page)).toHaveValue(publicAddress);
	await expect(addressField(page)).toBeFocused();
	// Once the cursor has left, the next answer brings the field up to date.
	await nameField(page).focus();
	await expect(addressField(page)).toHaveValue('other.example.com', soon);

	await saveChanges(page).click();
	await expect(saveChanges(page)).toBeDisabled();
	// Only what was typed is sent: the other person's changes stay.
	expect(await fleet.get(`/admin/nodes/${node.id}`)).toMatchObject({
		name: typed,
		public_address: 'other.example.com',
		public_ip: '203.0.113.7'
	});
	await expect(page.getByRole('heading', { level: 1, name: typed })).toBeVisible();
});

test('a poll does not clear the ports being typed on the page of a node', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	await page.goto(`/admin/nodes/${node.id}`);
	const ports = page.getByRole('region', { name: 'Ports' }).getByLabel('Port or range');
	await ports.fill('25600-25610');

	const polled = () =>
		page.waitForResponse((reply) => reply.url().endsWith(`/api/v1/admin/nodes/${node.id}`));
	await polled();
	await polled();

	await expect(ports).toHaveValue('25600-25610');
});

test('ports are listed and added on the page of a node, which the menu leads to', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	await openNodes(page);
	const menu = page.getByRole('button', { name: `Actions for ${node.name}` });
	await menu.filter({ visible: true }).click();
	await page.getByRole('menuitem', { name: 'Ports' }).click();
	await expect(page).toHaveURL(new RegExp(`/admin/nodes/${node.id}#ports$`));

	const section = page.getByRole('region', { name: 'Ports' });
	await expect(section.getByRole('heading', { name: 'Ports', exact: true })).toBeFocused();
	await expect(section.getByRole('heading', { name: 'Ports', exact: true })).toBeInViewport();
	await expect(section).toContainText('10 ports, 0 in use');

	// What is unsaved in the form above is neither sent nor lost by adding ports.
	await nameField(page).fill('not saved');
	const field = section.getByLabel('Port or range');
	await field.fill('70000');
	await field.press('Enter');
	await expect(field).toHaveAttribute('aria-invalid', 'true');
	await field.fill('25700-25704');
	await section.getByRole('button', { name: 'Add ports' }).click();
	await expect(section).toContainText('Added 25700–25704 on 0.0.0.0.');
	await expect(section).toContainText('15 ports, 0 in use');
	await expect(section.getByRole('row', { name: /25700–25704/ })).toBeVisible();
	await expect(field).toHaveValue('');
	await expect(nameField(page)).toHaveValue('not saved');
	await expect(saveChanges(page)).toBeEnabled();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('leaving a node with unsaved changes asks first', async ({ page, fleet }) => {
	const { node } = await fleet.pendingNode();
	await openNodes(page);
	await page.getByRole('link', { name: node.name }).filter({ visible: true }).click();
	await expect(saveChanges(page)).toBeDisabled();
	await nameField(page).fill('changed');
	await expect(page.getByText('Unsaved changes')).toBeVisible();

	await page.goBack();
	await expect(leaveQuestion(page)).toContainText('have not been saved');
	await leaveQuestion(page).getByRole('button', { name: 'Stay' }).click();
	await expect(nameField(page)).toHaveValue('changed');

	await page.goBack();
	await leaveQuestion(page).getByRole('button', { name: 'Leave' }).click();
	await expect(nodeEntry(page, node.name)).toBeVisible();
	expect((await fleet.get(`/admin/nodes/${node.id}`)).name).toBe(node.name);
});

test('a node can be revoked and then deleted from its page', async ({ page, fleet }) => {
	const node = await fleet.node();
	await page.goto(`/admin/nodes/${node.id}`);
	await expect(enrollStep(page)).toHaveCount(0);

	await page.getByRole('button', { name: 'Revoke' }).click();
	await leaveQuestion(page).getByRole('button', { name: 'Revoke node' }).click();
	await expect(enrollStep(page, 'Enrollment')).toBeVisible(soon);
	await expect(page.getByRole('button', { name: 'Revoke' })).toHaveCount(0);

	// What was typed goes with the node, so deleting does not ask about it as well.
	await nameField(page).fill('gone');
	await page.getByRole('button', { name: 'Delete' }).click();
	await leaveQuestion(page).getByRole('button', { name: 'Delete node' }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'Nodes' })).toBeVisible();
	await expect(leaveQuestion(page)).toHaveCount(0);
	await expect(page.getByText(node.name)).toHaveCount(0);
});

test('a node behind its panel says so and shows the command, until it is updated', async ({
	page,
	fleet
}) => {
	const sha256 = (text: string) => createHash('sha256').update(text).digest();
	const node = await fleet.node();
	node.fake.build = sha256('an older daemon');
	await node.fake.connect();
	await openNodes(page);
	const entry = nodeEntry(page, node.name);
	await expect(entry).toContainText('Update available', soon);

	const menu = page.getByRole('button', { name: `Actions for ${node.name}` });
	await menu.filter({ visible: true }).click();
	await page.getByRole('menuitem', { name: 'Update' }).click();
	const dialog = page.getByRole('dialog', { name: `Update ${node.name}` });
	await expect(dialog).toContainText('sudo akagane update');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	node.fake.build = sha256(daemonBuild);
	await node.fake.connect();
	await expect(dialog).toContainText('There is nothing to update.', soon);
	await expect(dialog).not.toContainText('sudo akagane update');
	await dialog.getByRole('button', { name: 'Close' }).first().click();
	await expect(entry).not.toContainText('Update available');
});
