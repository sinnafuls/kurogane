// Light mode and the panel's own name, colours and pictures. Branding is changed only on a
// worker's own panel, and put back afterwards, because the other tests read the panel's words.
import { fileURLToPath } from 'node:url';
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	openMenuButton,
	watchForProblems
} from './support/fixtures';
import { expect, soon, test } from './support/panel';

const picture = fileURLToPath(new URL('../static/apple-touch-icon.png', import.meta.url));

const html = (page: Page) => page.locator('html');
const choose = (page: Page, name: 'Dark' | 'Light' | 'System') =>
	page.getByRole('group', { name: 'Theme' }).getByRole('button', { name, exact: true }).click();
const background = (page: Page) =>
	page.evaluate(() => getComputedStyle(document.body).backgroundColor);

const lightBackground = 'rgb(247, 247, 248)';
const darkBackground = 'rgb(5, 5, 5)';

/** Gives this browser the light theme before any page of it runs. */
const useLight = (page: Page) =>
	page.addInitScript(() => localStorage.setItem('kurogane:theme', 'light'));

/** Puts the worker's panel back to its own look. */
async function unbrand(page: Page, panel: string): Promise<void> {
	const headers = { origin: panel };
	const own = { name: null, accent_dark: null, accent_light: null, default_theme: 'dark' };
	const api = `${panel}/api/v1/admin/branding`;
	expect((await page.request.patch(api, { headers, data: own })).status()).toBe(200);
	expect((await page.request.delete(`${api}/logo`, { headers })).status()).toBe(200);
	expect((await page.request.delete(`${api}/icon`, { headers })).status()).toBe(200);
}

test('a theme is chosen for one browser and is there before the page runs', async ({
	page,
	fleet
}) => {
	void fleet;
	const problems = await watchForProblems(page);
	await page.emulateMedia({ colorScheme: 'light' });
	await page.goto('/account');
	// The panel starts people with dark, whatever their device prefers.
	await expect(html(page)).toHaveAttribute('data-theme', 'dark');
	expect(await background(page)).toBe(darkBackground);

	await choose(page, 'Light');
	await expect(html(page)).toHaveAttribute('data-theme', 'light');
	expect(await background(page)).toBe(lightBackground);
	await expect(page.locator('meta[name="color-scheme"]')).toHaveAttribute('content', 'light');
	await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content', '#fafafa');
	await expectNoSeriousViolations(page);

	await choose(page, 'System');
	await expect(html(page)).toHaveAttribute('data-theme', 'light');
	await page.emulateMedia({ colorScheme: 'dark' });
	await expect(html(page)).toHaveAttribute('data-theme', 'dark');
	await page.emulateMedia({ colorScheme: 'light' });
	await expect(html(page)).toHaveAttribute('data-theme', 'light');
	await choose(page, 'Light');
	expect(problems).toEqual([]);

	// With none of the app's own code, so only the shell and its stylesheet can have done it.
	await page.route('**/_app/**/*.js', (route) => route.abort());
	await page.reload();
	await expect(html(page)).toHaveAttribute('data-theme', 'light');
	await expect(page.locator('meta[name="color-scheme"]')).toHaveAttribute('content', 'light');
});

test('people who have chosen nothing get the panel’s default theme', async ({
	page,
	fleet,
	another,
	panel
}) => {
	try {
		await page.goto('/admin/branding');
		await page
			.getByRole('group', { name: 'Default theme' })
			.getByRole('button', { name: 'Light' })
			.click();
		await page.getByRole('button', { name: 'Save', exact: true }).click();
		// The admin, who has chosen nothing either, sees it at once.
		await expect(html(page)).toHaveAttribute('data-theme', 'light');

		const other = await another(fleet.user());
		const problems = await watchForProblems(other);
		await other.goto(`${panel.url}/account`);
		await expect(html(other)).toHaveAttribute('data-theme', 'light');
		await choose(other, 'Dark');
		await other.reload();
		await expect(html(other)).toHaveAttribute('data-theme', 'dark');
		expect(problems).toEqual([]);
	} finally {
		await unbrand(page, panel.url);
	}
});

test('a name, a logo, an icon and an accent take the place of the panel’s own', async ({
	page,
	fleet,
	panel,
	browser
}) => {
	void fleet;
	const name = 'Iron </title> Works';
	try {
		await page.goto('/admin/branding');
		await expect(page).toHaveTitle('Branding · Kurogane');

		// The contrast is shown as the colour is typed, and a poor one is not saved.
		const accent = page.getByLabel('Light accent', { exact: true });
		const verdict = page.getByRole('status').filter({ hasText: 'Light accent:' });
		await accent.fill('#d98a5b');
		await expect(verdict).toContainText('It needs 4.5 to 1');
		await page.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(page.getByText(/Its contrast with the selected background is/)).toBeVisible();
		await accent.fill('#1d4ed8');
		await expect(verdict).toContainText('Enough.');
		await page.getByLabel('Name', { exact: true }).fill(name);
		await page.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(page).toHaveTitle(`Branding · ${name}`);

		await page.getByLabel('Logo file').setInputFiles(picture);
		await expect(page.getByRole('img', { name: 'The logo as it is now' })).toBeVisible(soon);
		await page.getByLabel('Icon file').setInputFiles(picture);
		await expect(page.getByRole('img', { name: 'The icon as it is now' })).toBeVisible(soon);
		await expectNoSeriousViolations(page);
		await expectNoSidewaysScrolling(page);

		// The menu, without loading the page again, and after it.
		for (const reload of [false, true]) {
			if (reload) await page.reload();
			if (isPhone(page)) await openMenuButton(page).click();
			await expect(page.getByRole('img', { name }).first()).toBeVisible();
			if (isPhone(page)) await page.keyboard.press('Escape');
			await expect(page.locator('link[rel="icon"]')).toHaveAttribute(
				'href',
				/\/api\/v1\/branding\/icon\?v=/
			);
		}

		const stranger = await browser.newContext();
		const sign = await stranger.newPage();
		const problems = await watchForProblems(sign);
		await sign.addInitScript(() => localStorage.setItem('kurogane:theme', 'light'));
		await sign.goto(`${panel.url}/sign-in`);
		await expect(sign.getByRole('heading', { level: 1 })).toHaveText(`Sign in to ${name}`);
		await expect(sign).toHaveTitle(`Sign in · ${name}`);
		await expect(sign.getByRole('img', { name }).first()).toBeVisible();
		expect(
			await sign.evaluate(() =>
				getComputedStyle(document.documentElement).getPropertyValue('--accent').trim()
			)
		).toBe('#1d4ed8');
		await expect(sign.locator('meta[property="og:title"]')).toHaveAttribute('content', name);
		await expectNoSeriousViolations(sign);
		expect(problems).toEqual([]);
		await stranger.close();
	} finally {
		await unbrand(page, panel.url);
	}
	await page.goto('/account');
	await expect(page).toHaveTitle('Account · Kurogane');
});

test('the branding page is for admins', async ({ fleet, another, panel }) => {
	const other = await another(fleet.user());
	await other.goto(`${panel.url}/admin/branding`);
	await expect(other.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible();
});

test('the main pages can be read in the light theme', async ({ page, fleet, another, panel }) => {
	test.slow();
	const server = await fleet.running();
	server.node.fake.put(server.id, 'server.properties', 'motd=Friday night\nview-distance=12\n');
	await useLight(page);

	const places: [path: string, heading: string | RegExp][] = [
		['/', 'Servers'],
		[`/servers/${server.id}`, server.name],
		[`/servers/${server.id}/files`, server.name],
		[
			`/servers/${server.id}/files?file=%2Fserver.properties`,
			isPhone(page) ? 'server.properties' : server.name
		],
		[`/servers/${server.id}/backups`, server.name],
		[`/servers/${server.id}/settings`, server.name],
		['/admin/overview', 'Overview'],
		['/admin/nodes', 'Nodes'],
		['/admin/templates', 'Templates'],
		['/admin/users', 'Users'],
		['/admin/email', 'Email'],
		['/admin/audit-log', 'Audit log'],
		['/admin/branding', 'Branding'],
		['/account', 'Account']
	];
	for (const [path, heading] of places) {
		await test.step(path, async () => {
			await page.goto(path);
			await expect(html(page)).toHaveAttribute('data-theme', 'light');
			await expect(page.getByRole('heading', { level: 1, name: heading })).toBeVisible(soon);
			await expectNoSeriousViolations(page);
		});
	}

	// A dialog over its scrim, and the sign-in page.
	await page.goto('/admin/nodes');
	await expect(page.getByRole('heading', { level: 1, name: 'Nodes' })).toBeVisible(soon);
	if (isPhone(page)) await page.getByRole('button', { name: 'Search', exact: true }).click();
	else await page.keyboard.press('Control+k');
	await expect(page.getByRole('dialog', { name: 'Search' })).toBeVisible();
	await expectNoSeriousViolations(page);
	const stranger = await another(fleet.user());
	await stranger.context().clearCookies();
	await useLight(stranger);
	await stranger.goto(`${panel.url}/sign-in`);
	await expect(html(stranger)).toHaveAttribute('data-theme', 'light');
	await expectNoSeriousViolations(stranger);
});
