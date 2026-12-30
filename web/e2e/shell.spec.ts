import type { Locator, Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	notFoundHeading,
	openMenuButton,
	signOutItem,
	userButton
} from './support/fixtures';
import { readyLine } from './support/fake-node';
import {
	commandField,
	consoleLog,
	expect,
	expectState,
	openServer,
	soon,
	test
} from './support/panel';

/** Marks an element, so that a later look can tell whether it is still that one. */
const mark = (element: Locator) => element.evaluate((node) => Object.assign(node, { kept: true }));
const marked = (element: Locator) => element.evaluate((node) => 'kept' in node);

const sidebar = (page: Page) => page.getByRole('complementary', { name: 'Sidebar' });
const popOut = (page: Page) =>
	page.getByRole('button', { name: 'Open the console in a new window' });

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

test('the console opens in a window of its own', async ({ page, fleet }) => {
	const server = await fleet.running();
	await openServer(page, server);
	await expectState(page, 'Running');
	// Phones have no windows to speak of.
	if (isPhone(page)) {
		await expect(popOut(page)).toBeHidden();
		return;
	}

	const opening = page.waitForEvent('popup');
	await popOut(page).click();
	const popup = await opening;

	await expect(popup).toHaveURL(`/servers/${server.id}/console`);
	await expect(popup).toHaveTitle(`${server.name} · Console`);
	await expect(consoleLog(popup)).toContainText(readyLine, soon);
	await expect(sidebar(popup)).toHaveCount(0);
	await expect(popup.getByRole('navigation')).toHaveCount(0);
	await expect(popOut(popup)).toHaveCount(0);
	await commandField(popup).fill('say from the window');
	await commandField(popup).press('Enter');
	await expect(consoleLog(popup)).toContainText('Ran say from the window', soon);
	// The page it came from goes on working.
	await expect(consoleLog(page)).toContainText('Ran say from the window', soon);

	// A second press finds the same window, without loading it again.
	await mark(popup.locator('body'));
	await popOut(page).click();
	expect(await marked(popup.locator('body'))).toBe(true);
	expect(page.context().pages()).toHaveLength(2);
});

test('a blocked console window is said', async ({ page, fleet }) => {
	test.skip(isPhone(page), 'there is no button on a phone');
	const server = await fleet.running();
	await openServer(page, server);
	await page.evaluate(() => {
		window.open = () => null;
	});

	await popOut(page).click();

	await expect(page.getByText('The browser blocked the window.')).toBeVisible();
});

test('the console window can be opened by its address and works when small', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	if (!isPhone(page)) await page.setViewportSize({ width: 480, height: 320 });

	await page.goto(`/servers/${server.id}/console`);

	await expect(page.getByRole('heading', { level: 1, name: server.name })).toBeVisible();
	await expect(consoleLog(page)).toContainText(readyLine, soon);
	await expect(commandField(page)).toBeInViewport({ ratio: 1 });
	await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeInViewport();
	await expect(page.getByRole('button', { name: 'Search console' })).toBeInViewport();
	await expect(page.getByRole('button', { name: 'Download log' })).toBeInViewport();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.getByRole('button', { name: 'Stop', exact: true }).click();
	const confirm = page.getByRole('alertdialog').getByRole('button', { name: /Stop/ });
	await confirm
		.or(page.getByRole('button', { name: 'Start', exact: true }))
		.first()
		.waitFor(soon);
	if (await confirm.isVisible()) await confirm.click();
	await expectState(page, 'Offline');
});

test('the console window of a server one may not see is not found', async ({ fleet, another }) => {
	const server = await fleet.running();
	const page = await another(fleet.user());

	await page.goto(`/servers/${server.id}/console`);

	await expect(notFoundHeading(page)).toBeVisible();
});

/** Where the account row is: the sidebar, which phones keep in a sheet. */
async function accountRow(page: Page): Promise<Locator> {
	if (!isPhone(page)) return sidebar(page);
	await openMenuButton(page).click();
	return page.getByRole('dialog', { name: 'Menu' });
}

/** A wide JPEG, drawn by the browser itself. */
async function jpeg(page: Page): Promise<Buffer> {
	const address = await page.evaluate(() => {
		const canvas = Object.assign(document.createElement('canvas'), { width: 600, height: 400 });
		const context = canvas.getContext('2d')!;
		context.fillStyle = '#97512a';
		context.fillRect(0, 0, 600, 400);
		context.fillStyle = '#fafafa';
		context.arc(300, 200, 120, 0, 2 * Math.PI);
		context.fill();
		return canvas.toDataURL('image/jpeg');
	});
	return Buffer.from(address.split(',')[1], 'base64');
}

test('a picture is uploaded, shown in the sidebar and removed again', async ({ page, fleet }) => {
	const user = fleet.user();
	await fleet.signIn(user);
	await page.goto('/account');
	const picture = page.getByRole('region', { name: 'Picture' });
	const file = picture.getByLabel('Picture file');
	const remove = picture.getByRole('button', { name: 'Remove picture' });
	await expect(picture.getByRole('button', { name: 'Choose picture' })).toBeVisible();
	await expect(remove).toHaveCount(0);

	await file.setInputFiles({
		name: 'notes.jpg',
		mimeType: 'image/jpeg',
		buffer: Buffer.from('not a picture')
	});
	await expect(picture.getByRole('alert')).toContainText('cannot be read');

	await file.setInputFiles({ name: 'me.jpg', mimeType: 'image/jpeg', buffer: await jpeg(page) });
	await expect(remove).toBeVisible();
	await expect(picture.getByRole('alert')).toBeEmpty();
	// At once, without a reload: cut to a square and made small.
	let row = await accountRow(page);
	const shown = row.locator('img');
	await expect(shown).toBeVisible();
	await expect
		.poll(() => shown.evaluate((img: HTMLImageElement) => [img.naturalWidth, img.naturalHeight]))
		.toEqual([256, 256]);

	await page.reload();
	row = await accountRow(page);
	await expect(row.locator('img')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	if (isPhone(page)) await page.keyboard.press('Escape');

	await remove.click();
	await expect(remove).toHaveCount(0);
	row = await accountRow(page);
	await expect(row.locator('img')).toHaveCount(0);
	// The initial is back.
	await expect(userButton(page, user)).toContainText(user.slice(0, 1).toUpperCase());
});

test('the button beside the account switches between dark and light', async ({ page, fleet }) => {
	const user = fleet.user();
	await fleet.signIn(user);
	await page.goto('/');
	const html = page.locator('html');
	await expect(html).toHaveAttribute('data-theme', 'dark');

	let row = await accountRow(page);
	await row.getByRole('button', { name: 'Switch to light theme' }).click();
	await expect(html).toHaveAttribute('data-theme', 'light');
	await expectNoSeriousViolations(page);
	await page.reload();
	await expect(html).toHaveAttribute('data-theme', 'light');
	row = await accountRow(page);
	await row.getByRole('button', { name: 'Switch to dark theme' }).press('Enter');
	await expect(html).toHaveAttribute('data-theme', 'dark');
	await expect(row.getByRole('button', { name: 'Sign out' })).toBeVisible();

	// The collapsed sidebar has only the picture, so its menu has the switch.
	if (isPhone(page)) return;
	await row.getByRole('button', { name: 'Collapse sidebar' }).click();
	await expect(row.getByRole('button', { name: /theme|Sign out/ })).toHaveCount(0);
	await userButton(page, user).click();
	await expect(signOutItem(page)).toBeVisible();
	await page.getByRole('menuitem', { name: 'Switch to light theme' }).click();
	await expect(html).toHaveAttribute('data-theme', 'light');
});
