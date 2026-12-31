// Private networks, against the panel and a fake node.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName
} from './support/fixtures';
import { expect, soon, test } from './support/panel';

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string | RegExp) =>
	page.getByRole('button', { name, exact: typeof name === 'string' });

test('a network is made, filled, renamed and deleted by its owner', async ({
	page,
	fleet,
	another
}) => {
	// The panel takes a while to notice that a node has gone.
	test.slow();
	const server = await fleet.running();
	const owner = fleet.user();
	fleet.give(server, owner);
	const theirs = await another(owner);
	const name = freshName('proxy');
	const card = theirs.getByRole('region', { name });

	await theirs.goto('/private-networks');
	await expect(theirs.getByText('Every port of a server is open to the others')).toBeVisible(soon);
	await expect(theirs.getByRole('heading', { name: 'No private networks' })).toBeVisible();
	await expectNoSidewaysScrolling(theirs);
	await expectNoSeriousViolations(theirs);

	// With the keyboard alone.
	await button(theirs, 'Add network').focus();
	await theirs.keyboard.press('Enter');
	await dialog(theirs).getByLabel('Name').fill(name);
	await dialog(theirs).getByLabel('Node').selectOption(server.node.id);
	await dialog(theirs).getByLabel('Name').press('Enter');
	await expect(card).toContainText('No servers in it.');

	await button(theirs, `Add server to ${name}`).click();
	await dialog(theirs).getByLabel('Server').selectOption(server.id);
	await dialog(theirs).getByLabel('Alias').fill('Lobby');
	await dialog(theirs).getByRole('button', { name: 'Add server' }).click();
	await expect(dialog(theirs)).toContainText('a-z, 0-9');
	await expect(dialog(theirs).getByLabel('Alias')).toHaveAttribute('aria-invalid', 'true');
	await dialog(theirs).getByLabel('Alias').fill('lobby');
	await dialog(theirs).getByRole('button', { name: 'Add server' }).click();

	// The node says that it joined.
	const port = server.address.slice(server.address.lastIndexOf(':') + 1);
	await expect(card).toContainText(`lobby:${port}`);
	await expect(card.getByText('Connected', { exact: true })).toBeVisible(soon);
	await expectNoSidewaysScrolling(theirs);
	await expectNoSeriousViolations(theirs);

	await button(theirs, `Change alias of ${server.name}`).click();
	await dialog(theirs).getByLabel('Alias').fill('hub');
	await button(theirs, 'Save changes').click();
	await expect(card).toContainText(`hub:${port}`);

	// An admin sees whose it is. Nothing is in place on a node that is away.
	await page.goto('/private-networks');
	const seen = page.getByRole('region', { name });
	await expect(seen).toContainText(`owned by ${owner}`, soon);
	await expect(seen.getByText('Connected', { exact: true })).toBeVisible(soon);
	server.node.fake.disconnect();
	await expect(seen.getByText('Node offline')).toBeVisible({ timeout: 45_000 });

	await button(page, `Rename ${name}`).click();
	await dialog(page).getByLabel('Name').fill(`${name} 2`);
	await button(page, 'Save changes').click();
	await expect(page.getByRole('region', { name: `${name} 2` })).toBeVisible();

	await theirs.reload();
	await button(theirs, `Remove ${server.name}`).click();
	await button(theirs, 'Remove server').click();
	const renamed = theirs.getByRole('region', { name: `${name} 2` });
	await expect(renamed).toContainText('No servers in it.');

	await button(theirs, `Delete ${name} 2`).click();
	await button(theirs, 'Delete network').click();
	await expect(renamed).toBeHidden();
	await expectNoSidewaysScrolling(theirs);
});

test('what a node cannot do is said, and a failure to load can be tried again', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const name = freshName('old');
	await fleet.post('/private-networks', { name, node_id: server.node.id }, 201);

	let fail = true;
	await page.route('**/api/v1/private-networks', (route) => {
		if (!fail || route.request().method() !== 'GET') return route.fallback();
		return route.abort();
	});
	await page.goto('/private-networks');
	await expect(button(page, 'Retry')).toBeVisible(soon);
	fail = false;
	await button(page, 'Retry').click();
	await expect(page.getByRole('region', { name })).toBeVisible(soon);

	// The panel's answer for a daemon older than private networks.
	const message = "The node's daemon does not know private networks. Update Akagane on the node.";
	await page.route('**/api/v1/private-networks/*/servers/*', (route) =>
		route.fulfill({
			status: 409,
			contentType: 'application/problem+json',
			body: JSON.stringify({ status: 409, code: 'conflict', detail: message })
		})
	);
	await button(page, `Add server to ${name}`).click();
	await dialog(page).getByLabel('Server').selectOption(server.id);
	await dialog(page).getByLabel('Alias').fill('lobby');
	await dialog(page).getByRole('button', { name: 'Add server' }).click();
	await expect(dialog(page)).toContainText(message);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('what is not in place is said at 360 px, in both themes', async ({ page, fleet }) => {
	const server = await fleet.running();
	const name = freshName('narrow');
	await fleet.post('/private-networks', { name, node_id: server.node.id }, 201);
	await page.setViewportSize({ width: 360, height: 800 });
	await page.goto('/private-networks');

	// What the panel says before the node has said anything, and of an old daemon.
	let needsUpdate = false;
	await page.route('**/api/v1/private-networks', async (route) => {
		const response = await route.fetch();
		const list = (await response.json()) as {
			node: { needs_update: boolean };
			servers: { applied: boolean | null }[];
		}[];
		for (const network of list) {
			network.node.needs_update = needsUpdate;
			for (const member of network.servers) member.applied = needsUpdate ? false : null;
		}
		await route.fulfill({ response, json: list });
	});
	await button(page, `Add server to ${name}`).click();
	await dialog(page).getByLabel('Server').selectOption(server.id);
	await dialog(page).getByLabel('Alias').fill('a'.repeat(32));
	await expectNoSidewaysScrolling(page);
	await dialog(page).getByRole('button', { name: 'Add server' }).click();
	await expect(dialog(page)).toBeHidden();
	await page.reload();
	const card = page.getByRole('region', { name });
	await expect(card.getByText('Not applied yet')).toBeVisible(soon);
	for (const theme of ['light', 'dark']) {
		await page.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
		await page.reload();
		await expect(card.getByText('Not applied yet')).toBeVisible(soon);
		await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
		await expectNoSidewaysScrolling(page);
		await expectNoSeriousViolations(page);
	}
	needsUpdate = true;
	await expect(card.getByText('Node needs an update')).toBeVisible(soon);
	await expectNoSidewaysScrolling(page);
});
