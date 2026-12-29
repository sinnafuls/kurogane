// The Network page of design 15, against the panel and a fake node.
import type { Page } from '@playwright/test';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, soon, test } from './support/panel';

const ports = (page: Page) => page.getByRole('list', { name: 'Ports' }).getByRole('listitem');
const port = (page: Page, text: string) => ports(page).filter({ hasText: text });
const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string | RegExp) =>
	page.getByRole('button', { name, exact: typeof name === 'string' });

test('ports are added, noted, made primary and removed, within the limit', async ({
	page,
	fleet,
	another
}) => {
	const server = await fleet.running();
	const owner = fleet.user();
	fleet.give(server, owner);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Network' }).filter({ visible: true }).first().click();

	await expect(page.getByText('0 of 0 extra ports used.')).toBeVisible(soon);
	await expect(port(page, server.address)).toContainText('Primary');
	await expect(button(page, /^Remove/)).toHaveCount(0);
	await expect(page.getByText('takes effect the next time the server starts')).toBeVisible();

	// The owner may add none until an admin allows some.
	const theirs = await another(owner);
	await theirs.goto(`/servers/${server.id}/network`);
	await expect(button(theirs, 'Add port')).toBeDisabled(soon);
	await expect(theirs.getByText('Only an admin can add ports')).toBeVisible();
	await expect(button(theirs, 'Change limit')).toHaveCount(0);

	await button(page, 'Change limit').click();
	await dialog(page).getByLabel('Limit').fill('2');
	await button(page, 'Save').click();
	await expect(page.getByText('0 of 2 extra ports used.')).toBeVisible();

	await button(page, 'Add port').click();
	await dialog(page).getByLabel('Note').fill('web map');
	await dialog(page).getByLabel('Port').fill('80');
	await dialog(page).getByRole('button', { name: 'Add port' }).click();
	await expect(dialog(page)).toContainText('A port from 1024 to 65535.');
	await dialog(page).getByLabel('Port').fill('25649');
	await dialog(page).getByRole('button', { name: 'Add port' }).click();
	await expect(port(page, ':25649')).toContainText('web map');
	await expect(page.getByText('1 of 2 extra ports used.')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'Edit note of port 25649').click();
	await dialog(page).getByLabel('Note').fill('voice chat');
	await button(page, 'Save').click();
	await expect(port(page, ':25649')).toContainText('voice chat');

	await button(page, 'Make primary port 25649').click();
	await expect(port(page, ':25649')).toContainText('Primary');
	// The server's header follows.
	await expect(page.getByText('203.0.113.10:25649').filter({ visible: true })).toHaveCount(2);

	const old = server.address.split(':')[1];
	// From the keyboard: on a phone the last toast lies over the button.
	await button(page, `Remove port ${old}`).press('Enter');
	await dialog(page).getByRole('button', { name: 'Remove port' }).click();
	await expect(ports(page)).toHaveCount(1);
});

test('someone without the permission to see the ports has no such page', async ({
	fleet,
	another
}) => {
	const server = await fleet.running();
	const login = fleet.user();
	await fleet.share(server, login, ['console.read']);
	const theirs = await another(login);
	await theirs.goto(`/servers/${server.id}/network`);
	await expect(theirs.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible(soon);
	await theirs.goto(`/servers/${server.id}/settings`);
	await expect(theirs.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible(soon);
});
