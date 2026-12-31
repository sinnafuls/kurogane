// Self-service servers as they ship: the extension is installed, its frame is the real one and the
// panel answers its calls itself. The servers are made on a fake node.
import type { FrameLocator, Locator, Page, TestInfo } from '@playwright/test';
import { psql } from './support/backend';
import { mockApi } from './support/mock';
import { expect, soon, test } from './support/panel';

const gib = 1024 ** 3;

/** Presses a button as someone without a pointer would: focus on it, then Enter. */
async function press(button: Locator) {
	await expect(button).toBeVisible(soon);
	await button.focus();
	await expect(button).toBeFocused();
	await button.press('Enter');
}

async function type(page: Page, field: Locator, text: string) {
	await field.focus();
	await field.press('Control+a');
	await page.keyboard.type(text);
}

async function tick(box: Locator) {
	await box.focus();
	await box.press('Space');
	await expect(box).toBeChecked();
}

/** The page as a narrow phone shows it, in both themes, then as it was. */
async function narrow(
	page: Page,
	info: TestInfo,
	name: string,
	ready: (frame: FrameLocator) => Promise<void>
) {
	const before = page.viewportSize()!;
	for (const theme of ['light', 'dark']) {
		await page.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
		await page.setViewportSize({ width: 360, height: 1800 });
		await page.reload();
		const frame = page.frameLocator('main iframe');
		await ready(frame);
		for (const root of [page.locator('html'), frame.locator('html')]) {
			// Named in the failure, so that what is too wide can be found.
			const wide = await root.evaluate((html) =>
				[...html.querySelectorAll('*')]
					.filter((one) => one.getBoundingClientRect().right > html.clientWidth + 1)
					.slice(0, 8)
					.map((one) => `${one.tagName} ${one.id} ${one.className}`)
			);
			const over = await root.evaluate((html) => html.scrollWidth - html.clientWidth);
			expect(over, `${name} ${theme}: ${wide.join(', ')}`).toBe(0);
		}
		await page.screenshot({ path: info.outputPath(`${name}-${theme}.png`) });
	}
	await page.setViewportSize(before);
	await page.reload();
}

test('the menu works when the pages of extensions cannot be asked for', async ({ page, fleet }) => {
	const asked = await mockApi(page, /^\/extensions$/, () => [500, 'internal']);
	await page.goto(`${fleet.panel.url}/account`);
	await expect.poll(() => asked.length).toBeGreaterThan(0);
	const menu = page.getByRole('button', { name: 'Open menu' });
	if (await menu.isVisible()) await menu.click();
	await page.getByRole('link', { name: 'Servers' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Servers' })).toBeVisible(soon);
});

test('a budget is given, used within its bounds and taken away', async ({
	page,
	fleet,
	another
}, info) => {
	test.setTimeout(120_000);
	const node = await fleet.node();
	// As long as a name gets, with nowhere to break: it has to wrap at 360 px all the same.
	node.name = `${'n'.repeat(52)}${node.name.slice(-8)}`;
	psql(fleet.panel.databaseUrl, `UPDATE nodes SET name = '${node.name}' WHERE id = '${node.id}'`);
	const person = fleet.user();
	const serverName = `own-${person.slice(-6)}`;

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Self-service servers' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Self-service servers turned on' })).toBeChecked(
		soon
	);

	try {
		const theirs = await another(person);
		const problems: string[] = [];
		for (const one of [page, theirs]) {
			one.on('console', (message) => {
				if (/content security policy|cors/i.test(message.text())) problems.push(message.text());
			});
		}
		await theirs.goto('/extensions/self-service');
		const mine = theirs.frameLocator('main iframe');
		// The menu has the page of the extension beside what the panel has itself.
		const menu = theirs.getByRole('button', { name: 'Open menu' });
		await expect(theirs.getByRole('heading', { level: 1, name: 'My budget' })).toBeVisible(soon);
		const phone = await menu.isVisible();
		if (phone) await menu.click();
		const nav = theirs.getByRole('navigation', { name: 'Main' });
		await expect(nav.getByRole('link', { name: 'Private networks' })).toBeVisible(soon);
		await nav.getByRole('link', { name: 'Private networks' }).click();
		await expect(theirs).toHaveURL(/\/private-networks$/);
		if (phone) await menu.click();
		// And back, by the entry of the extension.
		await nav.getByRole('link', { name: 'My budget' }).click();
		await expect(theirs).toHaveURL(/\/extensions\/self-service$/);
		if (phone) await menu.click();
		if (phone) await theirs.keyboard.press('Escape');
		await expect(mine.getByText('You have no budget')).toBeVisible(soon);
		await expect(mine.getByRole('button', { name: 'New server' })).toBeHidden();
		await narrow(theirs, info, 'person-without', async (frame) => {
			await expect(frame.getByText('You have no budget')).toBeVisible(soon);
		});

		await page.goto('/admin/extensions/self-service');
		const admin = page.frameLocator('main iframe');
		await press(admin.getByRole('button', { name: 'New budget' }));
		await expect(admin.getByLabel('Who is it for?')).toBeFocused();
		await page.keyboard.type(person);
		await press(admin.getByRole('button', { name: `Choose ${person}` }));
		await expect(admin.getByLabel('Servers, from 0 to 100')).toBeFocused();
		await page.keyboard.type('1');
		// Nothing is read as no limit.
		await press(admin.getByRole('button', { name: 'Save budget' }));
		await expect(admin.getByText('Enter a total, or tick No limit.').first()).toBeVisible(soon);
		await expect(admin.getByText('Choose at least one node.')).toBeVisible();
		await type(page, admin.getByLabel('Memory in GB, in all'), '4');
		await tick(admin.getByLabel('No processor limit'));
		await type(page, admin.getByLabel('Disk space in GB, in all'), '20');
		await tick(admin.getByLabel(node.name));
		await tick(admin.getByLabel('Every template'));
		await press(admin.getByRole('button', { name: 'Save budget' }));
		await expect(admin.getByRole('status')).toHaveText(`The budget of ${person} is saved.`, soon);
		await narrow(page, info, 'admin', async (frame) => {
			await press(frame.getByRole('button', { name: `Change the budget of ${person}` }));
			await expect(frame.getByLabel('Servers, from 0 to 100')).toHaveValue('1');
		});

		await theirs.reload();
		await expect(mine.getByRole('heading', { name: 'Your budget' })).toBeVisible(soon);
		await press(mine.getByRole('button', { name: 'New server' }));
		const form = mine.locator('#form');
		await expect(form.getByLabel('Name', { exact: true })).toBeFocused(soon);
		await theirs.keyboard.type(serverName);
		await form.getByLabel('Group').selectOption({ label: 'Minecraft' });
		await form.getByLabel('Template').selectOption({ label: 'Minecraft (Paper)' });
		await form.getByLabel('Node').selectOption({ label: node.name });
		await tick(form.getByLabel('I accept the Minecraft EULA'));
		await type(theirs, form.getByLabel('Memory in GB'), '5');
		await type(theirs, form.getByLabel('Processor cores'), '1');
		await type(theirs, form.getByLabel('Disk space in GB'), '10');
		// More than there is, and the form stays as it was typed.
		await press(form.getByRole('button', { name: 'Create server' }));
		await expect(form.getByRole('alert')).toContainText(
			'The budget does not have enough memory left: 4 GB can still be given.',
			soon
		);
		await type(theirs, form.getByLabel('Memory in GB'), '2');
		await press(form.getByRole('button', { name: 'Create server' }));
		await expect(mine.getByRole('status')).toHaveText(`${serverName} is being installed.`, soon);

		const id = psql(fleet.panel.databaseUrl, `SELECT id FROM servers WHERE name = '${serverName}'`);
		const server = { id, name: serverName, address: '', node };
		await fleet.state(server, 'running');
		const list = mine.getByRole('list', { name: 'Your servers' });
		await expect(list.getByRole('button', { name: `Delete ${serverName}` })).toHaveCount(0);

		await press(list.getByRole('button', { name: `Resize ${serverName}` }));
		await expect(list.getByLabel('Memory in GB')).toBeFocused();
		await type(theirs, list.getByLabel('Memory in GB'), '5');
		await press(list.getByRole('button', { name: `Save the limits of ${serverName}` }));
		await expect(list.getByRole('alert')).toContainText('not have enough memory left', soon);
		await type(theirs, list.getByLabel('Memory in GB'), '3');
		await press(list.getByRole('button', { name: `Save the limits of ${serverName}` }));
		await expect(mine.getByRole('status')).toHaveText(
			`The limits of ${serverName} are changed.`,
			soon
		);
		expect((await fleet.get(`/servers/${id}`)).limits.memory_bytes).toBe(3 * gib);

		// Without the right, the server's own settings offer no deletion either.
		await theirs.goto(`/servers/${id}/settings`);
		const deletion = theirs.getByRole('heading', { name: 'Delete server' });
		await expect(theirs.getByRole('heading', { name: 'Name', exact: true })).toBeVisible(soon);
		await expect(deletion).toHaveCount(0);

		await page.goto('/admin/extensions/self-service');
		await press(admin.getByRole('button', { name: `Change the budget of ${person}` }));
		await tick(admin.getByLabel('They may delete servers they made themselves'));
		await press(admin.getByRole('button', { name: 'Save budget' }));
		await expect(admin.getByRole('status')).toHaveText(`The budget of ${person} is saved.`, soon);

		await theirs.reload();
		await expect(deletion).toBeVisible(soon);
		await theirs.goto('/extensions/self-service');
		await narrow(theirs, info, 'person', async (frame) => {
			await press(frame.getByRole('button', { name: `Resize ${serverName}` }));
			await press(frame.getByRole('button', { name: 'New server' }));
			await expect(frame.locator('#form').getByLabel('Name', { exact: true })).toBeFocused(soon);
		});
		await expect(mine.getByRole('heading', { name: 'Your budget' })).toBeVisible(soon);
		await theirs.screenshot({ path: info.outputPath('person-as-is.png') });
		await press(list.getByRole('button', { name: `Delete ${serverName}` }));
		await expect(list.getByRole('textbox')).toBeFocused();
		await theirs.keyboard.type(serverName);
		await press(list.getByRole('button', { name: `Delete ${serverName} for good` }));
		await expect(mine.getByRole('status')).toHaveText(`${serverName} is being deleted.`, soon);

		await press(admin.getByRole('button', { name: `Remove the budget of ${person}` }));
		await press(admin.getByRole('button', { name: `Remove the budget of ${person} now` }));
		await expect(admin.getByRole('status')).toContainText('has no budget', soon);
		await theirs.reload();
		await expect(mine.getByText('You have no budget')).toBeVisible(soon);
		expect(problems).toEqual([]);
	} finally {
		await fleet.delete('/admin/extensions/self-service');
	}
});
