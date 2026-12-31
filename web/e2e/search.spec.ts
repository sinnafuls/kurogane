import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	settle
} from './support/fixtures';
import { expect, listEntry, openServer, soon, test } from './support/panel';

const palette = (page: Page) => page.getByRole('dialog', { name: 'Search' });
const field = (page: Page) => palette(page).getByRole('combobox');
const option = (page: Page, name: string | RegExp) => palette(page).getByRole('option', { name });
const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name });

/** Opens the palette the way the page offers it: the keyboard, or the phone's Search button. */
async function openPalette(page: Page): Promise<void> {
	if (isPhone(page)) {
		await page.getByRole('button', { name: 'Search', exact: true }).click();
	} else {
		// The shortcut belongs to the shell, so the shell has to be there before the key is.
		await expect(page.getByRole('button', { name: /Search servers and pages/ })).toBeVisible();
		await page.keyboard.press('Control+k');
	}
	await expect(palette(page)).toBeVisible();
	await expect(field(page)).toBeFocused();
}

test('the palette finds a server and opens its console with the keyboard alone', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	const first = await fleet.running(node);
	const second = await fleet.running(node);
	await page.goto('/');
	await expect(listEntry(page, second.name)).toBeVisible();

	await openPalette(page);

	await expect(option(page, first.name)).toBeVisible(soon);
	await expect(option(page, second.name)).toBeVisible();
	for (const name of ['Servers', 'Nodes', 'Users', 'Audit log', 'New server']) {
		await expect(option(page, new RegExp(`^${name}$`))).toBeVisible();
	}
	// Servers and pages, and nothing that acts on a server.
	await expect(palette(page).getByRole('option', { name: /restart|stop|kill|start/i })).toHaveCount(
		0
	);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.keyboard.type(second.name);
	await expect(option(page, first.name)).toHaveCount(0);
	await expect(option(page, second.name)).toHaveAttribute('aria-selected', 'true');
	await page.keyboard.press('Enter');

	await expect(heading(page, second.name)).toBeVisible();
	await expect(palette(page)).toHaveCount(0);
});

test('the palette finds a server by its address and says when nothing matches', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	const first = await fleet.running(node);
	const second = await fleet.running(node);
	await page.goto('/');
	await openPalette(page);
	await expect(option(page, first.name)).toBeVisible(soon);

	await field(page).fill(second.address);
	await expect(option(page, second.name)).toBeVisible();
	await expect(option(page, first.name)).toHaveCount(0);

	await field(page).fill('zzzz-nothing-has-this-name');
	await expect(palette(page).getByRole('option')).toHaveCount(0);
	await expect(palette(page).getByText(/Nothing matches/)).toBeVisible();

	await page.keyboard.press('Escape');
	await expect(palette(page)).toHaveCount(0);
	await expect(heading(page, 'Servers')).toBeVisible();
});

test('the palette opens on every page and leads to the pages an admin has', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await page.goto('/');
	await expect(listEntry(page, server.name)).toBeVisible();

	// From the list to the nodes, with the arrow keys.
	await openPalette(page);
	await page.keyboard.type('nodes');
	await expect(option(page, /^Nodes$/)).toHaveAttribute('aria-selected', 'true');
	await page.keyboard.press('Enter');
	await expect(heading(page, 'Nodes')).toBeVisible();

	// From the nodes to the form.
	await openPalette(page);
	await page.keyboard.type('new');
	await expect(option(page, /^New server$/)).toBeVisible();
	for (let presses = 0; presses < 5; presses++) {
		if ((await option(page, /^New server$/).getAttribute('aria-selected')) === 'true') break;
		await page.keyboard.press('ArrowDown');
	}
	await page.keyboard.press('Enter');
	await expect(heading(page, 'New server')).toBeVisible();

	// From the form back to the list.
	await openPalette(page);
	await option(page, /^Servers$/).click();
	await expect(heading(page, 'Servers')).toBeVisible();
	await expect(palette(page)).toHaveCount(0);

	// And from a console, where a phone has it in the server's menu.
	await openServer(page, server);
	if (isPhone(page)) {
		await page.getByRole('button', { name: 'More actions' }).click();
		await page.getByRole('menuitem', { name: 'Search' }).click();
	} else {
		await page.keyboard.press('Control+k');
	}
	await expect(palette(page)).toBeVisible();
	await expect(field(page)).toBeFocused();
	await expect(option(page, server.name)).toBeVisible(soon);
	await expectNoSidewaysScrolling(page);
});

test('someone who is not an admin finds their own servers and no admin page', async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	const others = await fleet.running(node);
	const own = await fleet.running(node);
	const user = fleet.user();
	fleet.give(own, user);
	await fleet.signIn(user);
	await page.goto('/');
	await expect(listEntry(page, own.name)).toBeVisible();

	await openPalette(page);

	await expect(option(page, own.name)).toBeVisible(soon);
	await expect(option(page, /^Servers$/)).toBeVisible();
	await expect(option(page, others.name)).toHaveCount(0);
	await expect(palette(page).getByText('Nodes')).toHaveCount(0);
	await expect(palette(page).getByText('New server')).toHaveCount(0);
	await expect(option(page, /^About$/)).toBeVisible();
	await expect(option(page, /^Private networks$/)).toBeVisible();
	await expect(palette(page).getByRole('option')).toHaveCount(4);

	// Asking for them by name finds nothing either.
	await field(page).fill('nodes');
	await expect(palette(page).getByRole('option')).toHaveCount(0);
	await field(page).fill(others.name);
	await expect(palette(page).getByRole('option')).toHaveCount(0);
});

test('the palette says so when the servers cannot be loaded, and loads them on Retry', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	await page.goto('/');
	await expect(listEntry(page, server.name)).toBeVisible();
	await settle(page);
	const lost = '**/api/v1/servers?*';
	await page.route(lost, (route) => route.abort());

	await openPalette(page);

	const notice = palette(page).getByRole('alert');
	await expect(notice).toContainText('The servers could not be loaded.', soon);
	await expect(option(page, server.name)).toHaveCount(0);
	// The pages need no answer from the panel.
	await expect(option(page, /^Servers$/)).toBeVisible();

	await page.unroute(lost);
	await notice.getByRole('button', { name: 'Retry' }).click();

	await expect(option(page, server.name)).toBeVisible(soon);
	await expect(notice).toHaveCount(0);
});

test('the palette is fetched when it is first opened, not with the page', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const scripts: string[] = [];
	page.on('request', (request) => {
		if (request.resourceType() === 'script') scripts.push(request.url());
	});
	await page.goto('/');
	await expect(listEntry(page, server.name)).toBeVisible();
	await settle(page);
	const withThePage = scripts.length;
	expect(withThePage).toBeGreaterThan(0);

	await openPalette(page);
	await expect(option(page, server.name)).toBeVisible(soon);

	expect(scripts.length, 'opening the palette fetched no code').toBeGreaterThan(withThePage);
	// A second opening has it already.
	await page.keyboard.press('Escape');
	await expect(palette(page)).toHaveCount(0);
	const afterFirst = scripts.length;
	await openPalette(page);
	await expect(option(page, server.name)).toBeVisible(soon);
	expect(scripts.length).toBe(afterFirst);
});

test('closing the palette gives the focus back, and it does not open over a dialog', async ({
	page,
	fleet
}) => {
	await fleet.pendingNode();
	await page.goto('/');
	const opener = isPhone(page)
		? page.getByRole('button', { name: 'Search', exact: true })
		: page.getByRole('button', { name: /Search servers and pages/ });

	await opener.click();
	await expect(palette(page)).toBeVisible();
	await page.keyboard.press('Escape');
	await expect(palette(page)).toHaveCount(0);
	await expect(opener).toBeFocused();

	if (isPhone(page)) return;
	await page.getByRole('link', { name: 'Nodes' }).click();
	await page
		.getByRole('button', { name: /^Actions for / })
		.first()
		.click();
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	const question = page.getByRole('heading', { name: /^Delete .+\?$/ });
	await expect(question).toBeVisible();
	await page.keyboard.press('Control+k');
	await expect(question).toBeVisible();
	await expect(palette(page)).toHaveCount(0);
});
