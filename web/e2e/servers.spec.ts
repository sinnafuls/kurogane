import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	isPhone
} from './support/fixtures';
import { installFailureLine, installProblem, readyLine } from './support/fake-node';
import {
	commandField,
	consoleLog,
	expect,
	expectState,
	listEntry,
	openServer,
	ports,
	powerButton,
	publicAddress,
	shown,
	soon,
	tabUntil,
	test,
	type Fleet,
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
	// On a phone the filter is behind its own button; the top bar's Search opens the palette.
	if (isPhone(page)) await page.getByRole('button', { name: 'Filter servers' }).click();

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

/** A server whose install failed, which the list shows with the reason. */
async function failedInstall(fleet: Fleet) {
	const node = await fleet.node();
	node.fake.failInstalls = true;
	const server = await fleet.create(node);
	await fleet.state(server, 'install_failed');
	return server;
}

test('on a phone a long problem leaves the server its name', async ({ page, fleet }) => {
	await page.setViewportSize({ width: 390, height: 844 });
	const server = await failedInstall(fleet);

	await page.goto('/');

	const entry = page.getByRole('listitem').filter({ hasText: server.name });
	await expect(entry.getByText('Install failed', { exact: true })).toBeVisible(soon);
	await expect(entry).toContainText(installProblem);
	const name = entry.getByText(server.name, { exact: true });
	await expect(name).toBeVisible();
	const widths = await name.evaluate((element) => ({
		shown: element.clientWidth,
		needed: element.scrollWidth
	}));
	expect(widths.needed, 'the name is cut').toBeLessThanOrEqual(widths.shown);
	await expectNoSidewaysScrolling(page);
});

test('what went wrong ends with one full stop in the console', async ({ page, fleet }) => {
	const server = await failedInstall(fleet);

	await openServer(page, server);

	expect(installProblem.endsWith('.')).toBe(true);
	const notice = page.getByRole('alert').filter({ hasText: 'The install failed' });
	await expect(notice).toContainText(`${installProblem} The output below ends where it stopped.`);
	await expect(notice).not.toContainText('..');
});

test('a line gets its level from the log prefix it starts with and from nothing else', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await openServer(page, server);
	const lines: [text: string, level: string][] = [
		["[12:00:00 WARN]: Can't keep up! Is the server overloaded?", 'WARN'],
		['[12:00:01] [Server thread/ERROR]: Encountered an unexpected exception', 'ERROR'],
		['[12:00:02 INFO]: <ironfox> this is an error', 'INFO'],
		['[12:00:03] [Server thread/WARNING]: Ambiguity between arguments', 'WARN'],
		['[12:00:04 SEVERE]: The world could not be saved', 'ERROR'],
		['[12:00:05] [main/FATAL]: Failed to start the server', 'ERROR'],
		// Words in a message, and brackets that do not start the line, say nothing of the level.
		['<ironfox> error: WARN [ERROR] all of it is broken', ''],
		['ironfox said [12:00:06 ERROR]: not a prefix', ''],
		['[ironfox] [ERROR] a name in brackets first', ''],
		['[12:00:07 DEBUG]: a level the panel has no colour for', '']
	];

	server.node.fake.say(server.id, ...lines.map(([text]) => text));
	// Colour around the prefix is not part of the text.
	server.node.fake.say(server.id, '\u001b[33m[12:00:08 WARN]: \u001b[0mcoloured');

	await expect(consoleLog(page)).toContainText('coloured');
	const spoken = await consoleLog(page).locator('p').allTextContents();
	// Each line is spoken as its time, its level if it has one, and its text as it was sent.
	for (const [text, level] of [...lines, ['[12:00:08 WARN]: coloured', 'WARN']]) {
		const line = spoken.find((candidate) => candidate.endsWith(text));
		expect(line, text).toMatch(/^\d\d:\d\d:\d\d /);
		expect(line?.slice(8), text).toBe(level ? ` ${level} ${text}` : ` ${text}`);
	}
	const ready = spoken.find((candidate) => candidate.endsWith(readyLine));
	expect(ready?.slice(8)).toBe(` ${readyLine}`);
});

test('CPU reads the same in the list and in the console', async ({ page, fleet }) => {
	// The test node reports 12.5% of one core; the server may use two cores, so that is 6.25%.
	const server = await fleet.running();
	await page.goto('/');
	const entry = listEntry(page, server.name);
	await expect(entry).toContainText(/\d+%/, soon);
	const listed = /(\d+)%/.exec((await entry.textContent()) ?? '')?.[1];

	await entry.getByRole('link', { name: new RegExp(server.name) }).click();
	await expect(page.getByRole('heading', { level: 1, name: server.name })).toBeVisible();
	const tile = shown(page, 'CPU').locator('..');
	await expect(tile).toContainText(/[\d.]+%/, soon);
	const live = /([\d.]+)%/.exec((await tile.textContent()) ?? '')?.[1];

	expect(listed).toBe('6');
	// The console has room for a decimal on wide screens; rounded, it is the list's figure.
	expect(String(Math.round(Number(live)))).toBe(listed);
	expect(Number(live)).toBeCloseTo(6.25, 0);
});

test('an error goes when its field changes, and nothing is checked while typing', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	await openNewServer(page);
	await chooseNode(page, node);
	const hint = page.getByText(/Empty uses the lowest free port/);
	await expect(hint).toBeVisible(soon);
	/** How far the hint is below its field. */
	const gap = async () => {
		const [field, text] = [await portField(page).boundingBox(), await hint.boundingBox()];
		return (text?.y ?? 0) - ((field?.y ?? 0) + (field?.height ?? 0));
	};
	const before = await gap();
	await portField(page).fill('80');

	await createButton(page).click();

	for (const field of [nameField(page), portField(page), eulaBox(page)]) {
		await expect(field).toHaveAttribute('aria-invalid', 'true');
	}
	expect(await gap(), 'the hint moved when the error appeared').toBeCloseTo(before, 0);

	await nameField(page).fill('n');
	await expect(nameField(page)).not.toHaveAttribute('aria-invalid', 'true');
	await expect(nameField(page)).toHaveAccessibleDescription('');
	// The other fields keep theirs.
	await expect(portField(page)).toHaveAttribute('aria-invalid', 'true');
	await expect(eulaBox(page)).toHaveAttribute('aria-invalid', 'true');

	// Still not a port a server can have, but it is not judged until the form is sent again.
	await portField(page).fill('81');
	await expect(portField(page)).not.toHaveAttribute('aria-invalid', 'true');
	await expect(portField(page)).not.toHaveAccessibleDescription(/Use a port/);
	await eulaBox(page).check();
	await expect(eulaBox(page)).not.toHaveAttribute('aria-invalid', 'true');

	await createButton(page).click();
	await expect(portField(page)).toHaveAttribute('aria-invalid', 'true');
	await expect(nameField(page)).not.toHaveAttribute('aria-invalid', 'true');
});

test('the summary shows an address only for a port a server can have', async ({ page, fleet }) => {
	const node = await fleet.node();
	await openNewServer(page);
	await chooseNode(page, node);
	const address = page
		.getByRole('complementary', { name: 'Summary' })
		.getByText('Address', { exact: true })
		.locator('..');
	await expect(address).toContainText(`${publicAddress}:25640`, soon);

	for (const wrong of ['99999', '80', '25x']) {
		await portField(page).fill(wrong);
		await expect(address).toContainText('Not set');
		await expect(address).not.toContainText(publicAddress);
	}

	await portField(page).fill('25645');
	await expect(address).toContainText(`${publicAddress}:25645`);
});

test('a limit is set by its slider or its field, and each follows the other', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	await openNewServer(page);
	await chooseNode(page, node);
	const slider = page.getByRole('slider', { name: 'Memory' });
	const field = page.getByLabel('Memory (GB)');
	const summary = page
		.getByRole('complementary', { name: 'Summary' })
		.getByText('Memory', { exact: true })
		.locator('..');

	// It ends at what the node has.
	await expect(slider).toHaveAttribute('max', '32');
	await expect(slider).toHaveValue('4');
	await slider.press('ArrowRight');
	await expect(field).toHaveValue('4.5');
	await expect(summary).toContainText('4.5 GB');
	await slider.press('End');
	await expect(field).toHaveValue('32');

	await field.fill('6');
	await expect(slider).toHaveValue('6');
	await expect(slider).toHaveAttribute('aria-valuetext', '6 GB');

	// The field takes what the slider cannot show, and keeps it as typed.
	await field.fill('48');
	await expect(slider).toHaveValue('32');
	await expect(field).toHaveValue('48');
	await expect(summary).toContainText('48 GB');

	await field.fill('lots');
	await createButton(page).click();
	await expect(field).toHaveAttribute('aria-invalid', 'true');
	await slider.press('Home');
	await expect(field).toHaveValue('1');
	await expect(field).not.toHaveAttribute('aria-invalid', 'true');
	await expectNoSidewaysScrolling(page);
});

test('a limit from the slider and one that was typed are what the server gets', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	const name = `limits-${node.name}`;
	await openNewServer(page);
	await nameField(page).fill(name);
	await chooseNode(page, node);
	await page.getByRole('slider', { name: 'CPU' }).press('ArrowRight');
	await page.getByLabel('Disk (GB)').fill('7.5');
	await eulaBox(page).check();
	await createButton(page).click();
	await expect(page.getByRole('heading', { level: 1, name })).toBeVisible(soon);
	const { items } = await fleet.get('/servers?limit=100');
	const made = items.find((item: { name: string }) => item.name === name);
	expect(made.limits).toEqual({
		memory_bytes: 4 * 1024 ** 3,
		cpu_percent: 250,
		disk_bytes: 7.5 * 1024 ** 3
	});
});

test('at 1440 Name, Node and Port share a row and Image is among the settings', async ({
	page,
	fleet
}) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	await fleet.node();
	await openNewServer(page);

	const details = page.getByRole('region', { name: 'Details' });
	const fields = ['Name', 'Node', 'Port'].map((label) =>
		details.getByLabel(label, { exact: true })
	);
	const boxes = await Promise.all(fields.map((field) => field.boundingBox()));
	const tops = boxes.map((box) => Math.round(box?.y ?? -1));
	expect(tops, 'the three fields are not on one row').toEqual([tops[0], tops[0], tops[0]]);
	const lefts = boxes.map((box) => box?.x ?? 0);
	expect(lefts).toEqual([...lefts].sort((a, b) => a - b));

	await expect(details.getByLabel('Image', { exact: true })).toHaveCount(0);
	const settings = page.getByRole('region', { name: 'Settings' });
	await expect(settings.getByLabel('Image', { exact: true })).toBeVisible();
	await expectNoSidewaysScrolling(page);
});

test('a name cut short in the table can be read in full with the keyboard', async ({
	page,
	fleet
}) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	const name = `${'n'.repeat(44)}-${freshName('x')}`;
	const { node, enrollment } = await fleet.pendingNode(name);
	await fleet.post(`/admin/nodes/${node.id}/allocations`, { ip: '127.0.0.1', ports }, 201);
	const fake = await fleet.enroll(enrollment.token, enrollment.panel_address);
	const server = await fleet.running({ id: node.id, name, fake });
	await page.goto('/');
	const entry = page.getByRole('row').filter({ hasText: server.name });

	const cut = entry.getByRole('button', { name, exact: true });
	await expect(cut).toBeVisible();
	const full = page.getByRole('dialog', { name: `Node of ${server.name}` });
	await expect(full).toHaveCount(0);

	await tabUntil(page, cut);
	await page.keyboard.press('Enter');

	await expect(full).toBeVisible();
	await expect(full).toHaveText(name);
	const widths = await full.evaluate((element) => [element.scrollWidth, element.clientWidth]);
	expect(widths[0], 'the full name is cut too').toBeLessThanOrEqual(widths[1]);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.keyboard.press('Escape');
	await expect(full).toHaveCount(0);
	await expect(cut).toBeFocused();
});

test('the top bar is as tall on the list as on the other pages', async ({ page, fleet }) => {
	await page.setViewportSize({ width: 1440, height: 900 });
	const server = await fleet.running();
	const height = async () => (await page.getByRole('banner').boundingBox())?.height;

	await page.goto('/');
	await expect(listEntry(page, server.name)).toBeVisible();
	const list = await height();
	await newServerLink(page).click();
	await expect(page.getByRole('heading', { level: 1, name: 'New server' })).toBeVisible();
	const form = await height();
	await page.getByRole('link', { name: 'Nodes' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Nodes' })).toBeVisible();
	const nodes = await height();
	await openServer(page, server);
	const live = await height();

	expect(list).toBeGreaterThan(40);
	expect([form, nodes, live]).toEqual([list, list, list]);
});

test.describe('on a touch screen', () => {
	test.use({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });

	test('every state filter is at least 44 px wide and tall', async ({ page, fleet }) => {
		const server = await fleet.running();
		await page.goto('/');
		await expect(listEntry(page, server.name)).toBeVisible();

		await page.getByRole('button', { name: 'Filter servers' }).click();

		const filters = page.getByRole('group', { name: 'Filter by state' }).getByRole('button');
		await expect(filters).toHaveCount(4);
		for (const filter of await filters.all()) {
			const box = await filter.boundingBox();
			const label = (await filter.textContent())?.trim();
			expect(box?.width, `${label} is too narrow`).toBeGreaterThanOrEqual(44);
			expect(box?.height, `${label} is too low`).toBeGreaterThanOrEqual(44);
		}
		await expectNoSidewaysScrolling(page);
	});

	test('a long name of an offline node does not widen the list', async ({ page, fleet }) => {
		// A lost node counts as offline only after 30 seconds without a heartbeat.
		test.setTimeout(90_000);
		const server = await fleet.running();
		const long = `${'n'.repeat(52)}${server.node.name.slice(-8)}`;
		psql(
			fleet.panel.databaseUrl,
			`UPDATE nodes SET name = '${long}' WHERE id = '${server.node.id}'`
		);
		server.node.fake.disconnect();
		await page.goto('/');

		const notice = page.getByRole('alert').filter({ hasText: long });
		await expect(notice).toBeVisible({ timeout: 45_000 });
		await expectNoSidewaysScrolling(page);
	});
});

test('a server’s header shows its domain when there is one', async ({ page, fleet }) => {
	const server = await fleet.running();
	// Only Cloudflare can make a name active, so the panel's own answer is given one.
	await page.route(`**/api/v1/servers/${server.id}`, async (route) => {
		if (route.request().method() !== 'GET') return route.fallback();
		const reply = await route.fetch();
		await route.fulfill({
			response: reply,
			json: { ...(await reply.json()), domain: 'smp.example.com' }
		});
	});

	await openServer(page, server);
	await expect(page.getByText('smp.example.com').filter({ visible: true })).toHaveAttribute(
		'data-private'
	);
	await expect(page.getByText(server.address).filter({ visible: true })).toHaveCount(0);
});
