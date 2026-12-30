import type { Locator, Page } from '@playwright/test';
import { isPhone, openMenuButton } from './support/fixtures';
import { readyLine } from './support/fake-node';
import { consoleLog, expect, expectState, openServer, soon, test } from './support/panel';

/** Marks an element, so that a later look can tell whether it is still that one. */
const mark = (element: Locator) => element.evaluate((node) => Object.assign(node, { kept: true }));
const marked = (element: Locator) => element.evaluate((node) => 'kept' in node);

const sidebar = (page: Page) => page.getByRole('complementary', { name: 'Sidebar' });

test('the pages of a server share one sidebar and one header', async ({ page, fleet }) => {
	const server = await fleet.running();
	await openServer(page, server);
	await expectState(page, 'Running');

	// The menu is the sidebar's on wide screens and the row under the header on phones.
	const kept = [
		page.getByRole('navigation', { name: 'Server' }),
		page.getByRole('heading', { level: 1, name: server.name }),
		...(isPhone(page) ? [] : [sidebar(page)])
	];
	for (const element of kept) await mark(element);

	for (const name of ['Files', 'Settings', 'Console']) {
		await page.getByRole('navigation', { name: 'Server' }).getByRole('link', { name }).click();
		await expect(page).toHaveTitle(`${server.name} · ${name} · Kurogane`);
		for (const element of kept) expect(await marked(element), `after ${name}`).toBe(true);
	}
	await expect(consoleLog(page)).toContainText(readyLine, soon);
});

test('the admin pages share one sidebar and top bar', async ({ page, fleet }) => {
	await fleet.node();
	await page.goto('/admin/nodes');
	await expect(page.getByRole('heading', { level: 1, name: 'Nodes' })).toBeVisible();

	// Phones keep the sidebar in a sheet, so it is the button that opens it that stays.
	const kept = isPhone(page) ? openMenuButton(page) : sidebar(page);
	await mark(kept);
	if (isPhone(page)) await openMenuButton(page).click();
	await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Users' }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'Users' })).toBeVisible();
	await expect(page).toHaveTitle('Users · Kurogane');
	await expect(page.getByRole('dialog')).toHaveCount(0);
	expect(await marked(kept)).toBe(true);
	// As with a new page: the focus does not go back to the button that opened the menu.
	if (isPhone(page)) await expect(openMenuButton(page)).not.toBeFocused();
});

test('another server shows nothing of the first', async ({ page, fleet }) => {
	const node = await fleet.node();
	const first = await fleet.running(node);
	const second = await fleet.running(node);
	await openServer(page, first);
	first.node.fake.say(first.id, 'only on the first');
	await expect(consoleLog(page)).toContainText('only on the first');
	await mark(page.locator('body'));

	// A link within the app, as the search palette makes one, from one server to the other.
	await page.evaluate((href) => {
		const link = document.body.appendChild(document.createElement('a'));
		link.href = href;
		link.click();
		link.remove();
	}, `/servers/${second.id}`);

	await expect(page.getByRole('heading', { level: 1, name: second.name })).toBeVisible();
	await expect(consoleLog(page)).toContainText(readyLine, soon);
	await expect(consoleLog(page)).not.toContainText('only on the first');
	await expect(page.getByText(first.name)).toHaveCount(0);
	expect(await marked(page.locator('body')), 'the app was not loaded again').toBe(true);
});
