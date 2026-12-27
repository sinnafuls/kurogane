import type { Page } from '@playwright/test';
import { expectNoSeriousViolations, expectNoSidewaysScrolling, isPhone } from './support/fixtures';
import { installFailureLine, installProblem, readyLine } from './support/fake-node';
import {
	commandField,
	consoleLog,
	expect,
	expectState,
	listEntry,
	openServer,
	powerButton,
	publicAddress,
	shown,
	soon,
	tabUntil,
	test,
	type TestNode
} from './support/panel';

const newServerLink = (page: Page) => page.getByRole('link', { name: 'New server' });
const nameField = (page: Page) => page.getByLabel('Name', { exact: true });
const portField = (page: Page) => page.getByLabel('Port', { exact: true });
const eulaBox = (page: Page) => page.getByRole('checkbox', { name: /I accept the Minecraft EULA/ });
const createButton = (page: Page) => page.getByRole('button', { name: 'Create and install' });

async function openNewServer(page: Page): Promise<void> {
	await page.goto('/');
	await newServerLink(page).click();
	await expect(page.getByRole('heading', { level: 1, name: 'New server' })).toBeVisible();
	await page.getByRole('radio', { name: /Minecraft \(Paper\)/ }).check();
}

/** Picks a node whether the field is a native select or a listbox. */
async function chooseNode(page: Page, node: TestNode): Promise<void> {
	const field = page.getByLabel('Node', { exact: true });
	if ((await field.evaluate((element) => element.tagName)) === 'SELECT') {
		const option = field.locator('option').filter({ hasText: node.name });
		await field.selectOption((await option.getAttribute('value')) ?? '');
	} else {
		await field.click();
		await page.getByRole('option', { name: new RegExp(node.name) }).click();
	}
}

test('the list shows each server with its state, address and use, and keeps up', async ({
	page,
	fleet
}) => {
	// A lost node counts as offline only after 30 seconds without a heartbeat.
	test.setTimeout(90_000);
	const server = await fleet.running();

	await page.goto('/');

	const entry = listEntry(page, server.name);
	await expect(entry.getByText('Running', { exact: true })).toBeVisible();
	if (!isPhone(page)) await expect(entry).toContainText(server.address);
	await expect(entry).toContainText(/\d+%/, soon);
	await expect(entry).toContainText('0.5');

	await fleet.power(server, 'kill');
	await expect(entry.getByText('Offline', { exact: true })).toBeVisible(soon);

	server.node.fake.disconnect();
	await expect(entry.getByText('Unknown', { exact: true })).toBeVisible({ timeout: 45_000 });
});

test('a server created elsewhere appears in the open list', async ({ page, fleet }) => {
	const node = await fleet.node();
	const first = await fleet.running(node);
	await page.goto('/');
	await expect(listEntry(page, first.name)).toBeVisible();

	const second = await fleet.create(node);

	await expect(listEntry(page, second.name)).toBeVisible(soon);
});

test('the list can be filtered by name or address', async ({ page, fleet }) => {
	const node = await fleet.node();
	const first = await fleet.running(node);
	const second = await fleet.running(node);
	await page.goto('/');
	await expect(listEntry(page, second.name)).toBeVisible();
	const filter = page
		.getByRole('searchbox', { name: 'Filter by name or address' })
		.or(page.getByRole('textbox', { name: 'Filter by name or address' }));
	if (isPhone(page)) await page.getByRole('button', { name: 'Search', exact: true }).click();

	await filter.fill(second.name);

	await expect(listEntry(page, second.name)).toBeVisible();
	await expect(listEntry(page, first.name)).toHaveCount(0);
	expect(first.address).not.toBe(second.address);
});

test('a server can be created from the list and runs when installed', async ({ page, fleet }) => {
	const node = await fleet.node();
	const name = `created-${node.name}`;
	await openNewServer(page);

	await nameField(page).fill(name);
	await chooseNode(page, node);
	await portField(page).fill('25645');
	await eulaBox(page).check();
	await createButton(page).click();

	await expect(page.getByRole('heading', { level: 1, name })).toBeVisible(soon);
	await expectState(page, 'Running');
	await expect(consoleLog(page)).toContainText('Downloading the server');
	await expect(consoleLog(page)).toContainText(readyLine);
	const { items } = await fleet.get('/servers?limit=100');
	const made = items.filter((item: { name: string }) => item.name === name);
	expect(made).toHaveLength(1);
	expect(made[0].address).toBe(`${publicAddress}:25645`);
	expect(made[0].node.id).toBe(node.id);
});

test('nothing is created without a name and the EULA', async ({ page, fleet }) => {
	const node = await fleet.node();
	const before = (await fleet.get('/servers?limit=100')).items.length;
	await openNewServer(page);
	await chooseNode(page, node);
	await expect(eulaBox(page), 'the EULA is never accepted for the user').not.toBeChecked();

	await createButton(page).click();

	for (const field of [nameField(page), eulaBox(page)]) {
		await expect(field).toHaveAttribute('aria-invalid', 'true');
		await expect(field).toHaveAccessibleDescription(/\S/);
	}
	await expect(portField(page)).not.toHaveAttribute('aria-invalid', 'true');
	await expect(page.getByRole('heading', { level: 1, name: 'New server' })).toBeVisible();
	expect((await fleet.get('/servers?limit=100')).items).toHaveLength(before);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('a port that is taken is reported beside Port', async ({ page, fleet }) => {
	const node = await fleet.node();
	await fleet.running(node);
	const before = (await fleet.get('/servers?limit=100')).items.length;
	await openNewServer(page);
	await nameField(page).fill('second');
	await chooseNode(page, node);
	await portField(page).fill('25640');
	await eulaBox(page).check();

	await createButton(page).click();

	await expect(portField(page)).toHaveAttribute('aria-invalid', 'true');
	await expect(portField(page)).toHaveAccessibleDescription(/Another server uses this port\./);
	await expect(nameField(page)).toHaveValue('second');
	expect((await fleet.get('/servers?limit=100')).items).toHaveLength(before);
});

test('the console shows the output and the readings of a running server', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await openServer(page, server);
	await expectState(page, 'Running');

	server.node.fake.say(server.id, 'Alex joined the game');

	await expect(consoleLog(page)).toContainText(readyLine);
	await expect(consoleLog(page)).toContainText('Alex joined the game');
	await expect(shown(page, '512 MB')).toBeVisible(soon);
	await expect(shown(page, server.address)).toBeVisible();
});

test('output is shown as text, never as part of the page', async ({ page, fleet }) => {
	const server = await fleet.running();
	await openServer(page, server);
	const hostile = '<img src=x onerror="window.injected = true">';

	server.node.fake.say(server.id, hostile, '\u001b]0;title\u0007\u001b[2Jafter the escapes');

	await expect(consoleLog(page)).toContainText(hostile);
	await expect(consoleLog(page)).toContainText('after the escapes');
	await expect(consoleLog(page)).not.toContainText('\u001b');
	await expect(consoleLog(page)).toContainText(readyLine);
	await expect(page.locator('img[src="x"]')).toHaveCount(0);
	expect(await page.evaluate(() => 'injected' in window)).toBe(false);
});

test('a command reaches the server and its answer comes back', async ({ page, fleet }) => {
	const server = await fleet.running();
	await openServer(page, server);
	await expectState(page, 'Running');

	await commandField(page).fill('say hello');
	await commandField(page).press('Enter');

	await expect(consoleLog(page)).toContainText('Ran say hello', soon);
	await expect(commandField(page)).toHaveValue('');
	await commandField(page).press('ArrowUp');
	await expect(commandField(page)).toHaveValue('say hello');
	await commandField(page).fill('list');
	await page.getByRole('button', { name: 'Send command' }).click();
	await expect(consoleLog(page)).toContainText('Ran list', soon);
	const inputs = server.node.fake.commands.filter((command) => command.kind === 'input');
	expect(inputs.map((command) => command.input)).toEqual(['say hello', 'list']);
});

test('after a panel restart the console resumes with no line lost or repeated', async ({
	page,
	fleet,
	panel
}) => {
	test.slow();
	const server = await fleet.running();
	const { fake } = server.node;
	await openServer(page, server);
	// The page repeats only the newest 40 entries to assistive technology, so stay below that.
	const marks = (phase: string) => [1, 2, 3, 4, 5].map((n) => `${phase}-mark-${n}`);
	fake.say(server.id, ...marks('before'));
	await expect(consoleLog(page)).toContainText('before-mark-5');
	const sent = fake.commands.length;

	await panel.stop();
	fake.say(server.id, ...marks('down'));
	await panel.start();
	await fake.connect();
	fake.say(server.id, ...marks('after'));

	await expect(consoleLog(page)).toContainText('after-mark-5', { timeout: 45_000 });
	const text = (await consoleLog(page).textContent()) ?? '';
	const all = [...marks('before'), ...marks('down'), ...marks('after')];
	for (const mark of all) {
		expect(text.split(mark), mark).toHaveLength(2);
	}
	const places = all.map((mark) => text.indexOf(mark));
	expect(places).toEqual([...places].sort((a, b) => a - b));
	expect(text).not.toContain('skipped');
	await expectState(page, 'Running');
	const since = fake.commands.slice(sent).map((command) => command.kind);
	expect(since.filter((kind) => kind !== 'apply')).toEqual([]);
});

test('the power buttons stop, start and restart the server', async ({ page, fleet }) => {
	const server = await fleet.running();
	const { fake } = server.node;
	const kinds = () => fake.commands.map((command) => command.kind);
	await openServer(page, server);

	await powerButton(page, 'Stop').click();
	await expectState(page, 'Offline');
	await expect(commandField(page)).toBeDisabled();
	await expect(powerButton(page, 'Stop')).toHaveCount(0);

	await powerButton(page, 'Start').click();
	await expectState(page, 'Running');
	await expect(commandField(page)).toBeEnabled();

	await powerButton(page, 'Restart').click();
	await expect.poll(kinds).toContain('restart');
	await expectState(page, 'Running');
	expect(kinds().filter((kind) => kind !== 'apply')).toEqual([
		'install',
		'start',
		'stop',
		'start',
		'restart'
	]);
});

test('kill is asked for first', async ({ page, fleet }) => {
	const server = await fleet.running();
	const killed = () => server.node.fake.commands.some((command) => command.kind === 'kill');
	await openServer(page, server);
	const askToKill = async () => {
		await page.getByRole('button', { name: 'More actions' }).click();
		await page.getByRole('menuitem', { name: 'Kill' }).click();
		await expect(page.getByRole('alertdialog', { name: `Kill ${server.name}?` })).toBeVisible();
	};

	await askToKill();
	await page.getByRole('button', { name: 'Cancel' }).click();
	await expect(page.getByRole('alertdialog')).toHaveCount(0);
	expect(killed()).toBe(false);

	await askToKill();
	await page.getByRole('button', { name: 'Kill server' }).click();
	await expectState(page, 'Offline');
	expect(killed()).toBe(true);
});

test('a crash and a lost node are shown without a reload', async ({ page, fleet }) => {
	// A lost node counts as offline only after 30 seconds without a heartbeat.
	test.setTimeout(90_000);
	const server = await fleet.running();
	await openServer(page, server);

	server.node.fake.crash(server.id);
	await expectState(page, 'Crashed');
	await expect(page.getByText('The server crashed')).toBeVisible();
	await expect(powerButton(page, 'Start')).toBeEnabled();

	server.node.fake.disconnect();
	await expect(shown(page, 'Unknown')).toBeVisible({ timeout: 45_000 });
	await expect(page.getByText(`The node ${server.node.name} is offline`)).toBeVisible();
	await expect(commandField(page)).toBeDisabled();
	await expect(powerButton(page, 'Start')).toHaveAttribute('aria-disabled', 'true');
});

test('an install is followed to the end in the console', async ({ page, fleet }) => {
	const node = await fleet.node();
	node.fake.holdInstalls = true;
	const server = await fleet.create(node);
	await openServer(page, server);
	await expectState(page, 'Installing');
	await expect(consoleLog(page)).toContainText('Downloading the server');
	await expect(commandField(page)).toBeDisabled();

	node.fake.finishInstall(server.id);

	await expectState(page, 'Running');
});

test('a failed install says why and cannot be started', async ({ page, fleet }) => {
	const node = await fleet.node();
	node.fake.failInstalls = true;
	const server = await fleet.create(node);

	await openServer(page, server);

	await expectState(page, 'Install failed');
	await expect(consoleLog(page)).toContainText(installFailureLine);
	await expect(page.getByText(installProblem).filter({ visible: true }).first()).toBeVisible();
	const start = powerButton(page, 'Start');
	if ((await start.count()) > 0) await expect(start).toHaveAttribute('aria-disabled', 'true');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('the server can be opened and driven with the keyboard alone', async ({ page, fleet }) => {
	const server = await fleet.running();
	await page.goto('/');

	await tabUntil(
		page,
		listEntry(page, server.name).getByRole('link', { name: new RegExp(server.name) })
	);
	await page.keyboard.press('Enter');
	await expectState(page, 'Running');
	await tabUntil(page, commandField(page));
	await page.keyboard.type('list');
	await page.keyboard.press('Enter');
	await expect(consoleLog(page)).toContainText('Ran list', soon);
	// The output must not trap the focus.
	await tabUntil(page, powerButton(page, 'Stop'));
	await page.keyboard.press('Enter');
	await expectState(page, 'Offline');
	await expect(powerButton(page, 'Start')).toBeFocused();
});

test('the list, the form and the console fit and pass the accessibility check', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	const long = `${'w'.repeat(48)}-${node.name}`.slice(0, 64);
	const server = await fleet.create(node, long);
	await fleet.state(server, 'running');
	node.fake.say(server.id, 'x'.repeat(2000), 'word '.repeat(300));

	await page.goto('/');
	await expect(listEntry(page, long)).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await openNewServer(page);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await openServer(page, server);
	await expect(consoleLog(page)).toContainText('word word');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});
