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

const addNode = (page: Page) => page.getByRole('button', { name: 'Add node' });
const addDialog = (page: Page) => page.getByRole('dialog', { name: 'Add node' });
const enrollDialog = (page: Page, name: string) =>
	page.getByRole('dialog', { name: `Enroll ${name}` });
const nameField = (page: Page) => addDialog(page).getByLabel('Name', { exact: true });
const addressField = (page: Page) => addDialog(page).getByLabel('Public address');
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

interface Shown {
	name: string;
	token: string;
	command: string;
	panelAddress: string;
}

/** Fills the form and returns what the panel answered, which the token step must show. */
async function addThroughDialog(page: Page, name = freshName('node')): Promise<Shown> {
	await addNode(page).click();
	await nameField(page).fill(name);
	await addressField(page).fill(publicAddress);
	const answer = page.waitForResponse(
		(reply) => reply.url().endsWith('/api/v1/admin/nodes') && reply.request().method() === 'POST'
	);
	await createNode(page).click();
	const { enrollment } = await (await answer).json();
	await expect(enrollDialog(page, name)).toBeVisible();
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

	const added = await addThroughDialog(page);

	const dialog = enrollDialog(page, added.name);
	await expect(dialog.getByText(added.command, { exact: true })).toBeVisible();
	await expect(dialog.getByText(added.token, { exact: true })).toBeVisible();
	for (const text of await dialog.getByText(/akagane enroll/).allTextContents()) {
		expect(text).not.toContain(added.token);
	}
	await expect(waiting(page)).toBeVisible();
	const copy = dialog.getByRole('button', { name: /copy/i });
	await expect(copy).toHaveCount(2);
	const copied: string[] = [];
	for (const button of await copy.all()) {
		await button.click();
		copied.push(await page.evaluate(() => navigator.clipboard.readText()));
	}
	expect(copied.sort()).toEqual([added.command, added.token].sort());

	await fleet.enroll(added.token, added.panelAddress);

	await expect(page.getByText(`${added.name} is connected`)).toBeVisible(soon);
	await page.getByRole('button', { name: 'Done' }).click();
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(nodeEntry(page, added.name)).toContainText('Online', soon);
	await expectTokenGone(page, added.token);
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
	await expect(addDialog(page)).toBeVisible();
});

test('Cancel closes the form and creates nothing', async ({ page, fleet }) => {
	const before = (await fleet.get('/admin/nodes?limit=100')).items.length;
	await openNodes(page);
	await addNode(page).click();
	await nameField(page).fill('never');

	await page.getByRole('button', { name: 'Cancel' }).click();

	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(addNode(page)).toBeFocused();
	expect((await fleet.get('/admin/nodes?limit=100')).items).toHaveLength(before);
});

test('the token step survives a click outside and closes on Escape', async ({ page, fleet }) => {
	void fleet;
	await openNodes(page);
	const added = await addThroughDialog(page);

	await page.mouse.click(4, 4);
	await expect(waiting(page)).toBeVisible();
	await expect(enrollDialog(page, added.name)).toBeVisible();

	await page.keyboard.press('Escape');

	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(page.getByRole('alertdialog')).toHaveCount(0);
	await expect(addNode(page)).toBeFocused();
	await expectTokenGone(page, added.token);
	await page.reload();
	await expect(nodeEntry(page, added.name)).toBeVisible();
	await expectTokenGone(page, added.token);
});

test('each Close button of the token step closes it without asking', async ({ page, fleet }) => {
	void fleet;
	await openNodes(page);
	// The button that says Close, and the X in the corner.
	for (const which of [0, 1]) {
		const added = await addThroughDialog(page);
		const close = enrollDialog(page, added.name).getByRole('button', { name: 'Close' });
		await expect(close).toHaveCount(2);

		await close.nth(which).click();

		await expect(page.getByRole('dialog')).toHaveCount(0);
		await expect(page.getByRole('alertdialog')).toHaveCount(0);
		await expect(addNode(page)).toBeFocused();
		await expectTokenGone(page, added.token);
	}
});

test('an expired token is replaced by a new one', async ({ page, fleet }) => {
	void fleet;
	await page.clock.install();
	await openNodes(page);
	const added = await addThroughDialog(page);
	await expect(waiting(page)).toBeVisible();

	await page.clock.fastForward('16:00');

	const renew = enrollDialog(page, added.name).getByRole('button', { name: 'New token' });
	await expect(renew).toBeVisible();
	await expect(waiting(page)).toBeHidden();
	// The panel's clock did not move, so the new token would look expired to a browser ahead of it.
	await page.clock.setSystemTime(new Date());
	await renew.click();
	await expect(waiting(page)).toBeVisible();
	await expect(enrollDialog(page, added.name).getByText(added.token)).toHaveCount(0);
	await expect(enrollDialog(page, added.name).getByText(/^kgn_/)).toBeVisible();
});

test('a node that is not enrolled offers a new token', async ({ page, fleet }) => {
	const { node, enrollment } = await fleet.pendingNode();
	await openNodes(page);

	await nodeEntry(page, node.name)
		.getByRole('button', { name: `Actions for ${node.name}` })
		.click();
	await page.getByRole('menuitem', { name: 'New token' }).click();

	const dialog = enrollDialog(page, node.name);
	await expect(dialog).toBeVisible();
	const token = dialog.getByText(/^kgn_[0-9a-f]{64}_[0-9a-f]{64}$/);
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

	await expect(enrollDialog(page, name)).toBeVisible();
	// Focus stays inside the dialog.
	for (let presses = 0; presses < 12; presses++) {
		await page.keyboard.press('Tab');
		await expect(enrollDialog(page, name).locator(':focus')).toHaveCount(1);
	}
	await page.keyboard.press('Escape');
	await expect(addNode(page)).toBeFocused();
	expect(
		(await fleet.get('/admin/nodes?limit=100')).items.map((node: { name: string }) => node.name)
	).toContain(name);
});

test('the nodes page and its dialogs fit and pass the accessibility check', async ({
	page,
	fleet
}) => {
	await fleet.node();
	await fleet.pendingNode(`${'n'.repeat(50)}-${freshName('x')}`.slice(0, 64));
	await openNodes(page);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await addNode(page).click();
	await expect(addDialog(page)).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await page.keyboard.press('Escape');

	await addThroughDialog(page);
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
	const hint = addDialog(page).getByText(/The host name or IP address players connect to/);
	const error = addDialog(page).getByText('Enter the address players connect to.');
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
	await page.goto('/');
	await page.getByRole('link', { name: 'New server' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'New server' })).toBeVisible();
	const create = page.url();
	await openServer(page, server);
	return { server, nodes, create, console: page.url() };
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

	for (const address of [admin.nodes, admin.create]) {
		await page.goto(address);
		await expect(notFoundHeading(page)).toBeVisible();
		await expect(addNode(page)).toHaveCount(0);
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
	const dialog = page.getByRole('dialog', { name: `Edit ${node.name}` });
	await expect(dialog.getByLabel('Memory limit (GB)')).toHaveValue('8');
	await expect(dialog).toContainText('2 GB given to servers now.');
	await expect(dialog).toContainText('10 GB given to servers now.');

	const ip = dialog.getByLabel('IP shown for servers (optional)');
	const disk = dialog.getByLabel('Disk limit (GB)');
	await ip.fill('play.example.com');
	await dialog.getByRole('button', { name: 'Save changes' }).click();
	await expect(ip).toHaveAttribute('aria-invalid', 'true');
	await expect(dialog).toContainText('Enter an IPv4 or IPv6 address.');
	await ip.fill('198.51.100.9');
	await disk.fill('lots');
	await dialog.getByRole('button', { name: 'Save changes' }).click();
	await expect(disk).toHaveAttribute('aria-invalid', 'true');
	await disk.fill('100');
	await dialog.getByLabel('Public address').fill('node.example.com');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await dialog.getByRole('button', { name: 'Save changes' }).click();
	await expect(dialog).toBeHidden();
	// The list shows it at once.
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
