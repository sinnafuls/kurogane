// A server's Settings page and what the server list shows of it, against the panel and a
// fake node.
import type { Page } from '@playwright/test';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, listEntry, soon, test } from './support/panel';

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const section = (page: Page, name: string) => page.getByRole('region', { name, exact: true });

test('an admin renames, tags, suspends and deletes a server', async ({ page, fleet }) => {
	const node = await fleet.node();
	const server = await fleet.running(node);
	const other = await fleet.running(node);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Settings' }).filter({ visible: true }).first().click();

	await section(page, 'Name').getByLabel('Server name').fill(`${server.name}-new`);
	await button(page, 'Rename').click();
	const name = `${server.name}-new`;
	await expect(page.getByRole('heading', { level: 1, name })).toBeVisible(soon);

	// A server that runs cannot be reinstalled.
	await expect(button(page, 'Reinstall')).toBeDisabled();

	const limits = section(page, 'Limits');
	await limits.getByLabel('Memory (GB)').fill('3');
	await button(page, 'Save limits').click();
	await expect
		.poll(async () => (await fleet.get(`/servers/${server.id}`)).limits.memory_bytes)
		.toBe(3 * 1024 ** 3);

	await section(page, 'Tags').getByLabel('Tags').fill('Survival, EU');
	await button(page, 'Save tags').click();
	await expect(page.getByText('Tags saved')).toBeVisible();
	await expect(section(page, 'Mounts')).toContainText('No mount is set up');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'Suspend server').click();
	await dialog(page).getByRole('button', { name: 'Suspend server' }).click();
	await expect(button(page, 'Lift suspension')).toBeVisible(soon);

	await page.goto('/');
	await expect(listEntry(page, name)).toContainText('Suspended');
	await expect(listEntry(page, name)).toContainText('Survival');
	await expect(listEntry(page, other.name)).toBeVisible();
	// A phone keeps the filters behind a button.
	const toggle = button(page, 'Filter servers');
	if (await toggle.isVisible()) await toggle.click();
	await page.getByLabel('Filter by tag').selectOption('EU');
	await expect(listEntry(page, other.name)).toHaveCount(0);
	await expect(listEntry(page, name)).toBeVisible();
	await page.getByLabel('Filter by tag').selectOption('');
	await expect(listEntry(page, other.name)).toBeVisible();

	await page.goto(`/servers/${server.id}/settings`);
	// The menu, on a phone the row of pages, scrolls to the one that is open.
	const here = page.getByRole('link', { name: 'Settings', exact: true }).filter({ visible: true });
	await expect(here.first()).toBeInViewport();
	await button(page, 'Lift suspension').click();
	await expect(button(page, 'Suspend server')).toBeVisible(soon);

	await button(page, 'Delete server').click();
	await expect(dialog(page)).toContainText(
		'All of its backups are deleted with it, locked ones included.'
	);
	await dialog(page).getByRole('button', { name: 'Delete server' }).click();
	await expect(dialog(page)).toContainText('That is not the name of this server.');
	await dialog(page).getByRole('textbox').fill(name);
	await dialog(page).getByRole('button', { name: 'Delete server' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Servers' })).toBeVisible();
	await expect(listEntry(page, name)).toHaveCount(0, soon);
});

test('an owner has the name and reinstall, and nothing of the admin', async ({
	fleet,
	another
}) => {
	const server = await fleet.running();
	const owner = fleet.user();
	fleet.give(server, owner);
	await fleet.power(server, 'stop');
	await fleet.state(server, 'offline');
	const theirs = await another(owner);
	await theirs.goto(`/servers/${server.id}/settings`);

	await expect(section(theirs, 'Name')).toBeVisible(soon);
	for (const name of ['Owner', 'Limits', 'Tags', 'Suspension', 'Delete server']) {
		await expect(section(theirs, name)).toHaveCount(0);
	}
	await button(theirs, 'Reinstall').click();
	await dialog(theirs).getByRole('textbox').fill(server.name);
	await dialog(theirs).getByRole('button', { name: 'Reinstall' }).click();
	await expect(theirs.getByText('Reinstall started')).toBeVisible();
});

test('an admin moves a server, and it stays where it was when that does not work', async ({
	page,
	fleet
}) => {
	const from = await fleet.node();
	const server = await fleet.running(from);
	const to = await fleet.node();
	await page.goto(`/servers/${server.id}/settings`);
	const move = section(page, 'Move to another node');
	const stays = `The server is still on ${from.name}.`;
	const failedAt = /The last move failed on \d{1,2} \w+ \d\d:\d\d/;

	await expect(move.getByRole('button', { name: 'Move server' })).toBeDisabled(soon);
	await fleet.power(server, 'stop');
	await fleet.state(server, 'offline');

	const begin = async () => {
		await move.getByLabel('New node').selectOption({ label: to.name });
		await move.getByRole('button', { name: 'Move server' }).click();
	};
	from.fake.holdPacking = true;
	await begin();
	await expect(move).toContainText('15% done', soon);
	await page.reload();
	await expect(move).toContainText('15% done', soon);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await move.getByRole('button', { name: 'Cancel the move' }).click();
	await expect(move).toContainText(stays, soon);
	await expect(move).toContainText('The move was cancelled.');

	from.fake.holdPacking = false;
	from.fake.failPacking = 'the disk is full';
	await begin();
	await expect(move).toContainText('the disk is full', soon);
	await expect(move).toContainText(stays);
	// Told again on the next visit, with its time.
	await page.reload();
	await expect(move).toContainText(failedAt, soon);

	from.fake.failPacking = '';
	await begin();
	await expect(move).toContainText(`It is on ${to.name}.`, soon);
});
