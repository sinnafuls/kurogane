// Sleep, importing over SFTP, cloning, actions on many servers and the admin overview, against
// the panel and fake nodes. SQL needs a database host, so its endpoints are answered by the test.
import { readFileSync } from 'node:fs';
import type { Page } from '@playwright/test';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { sourceHostKey } from './support/fake-node';
import { mockApi, uuid } from './support/mock';
import { expect, expectState, listEntry, soon, test } from './support/panel';

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const section = (page: Page, name: string) => page.getByRole('region', { name, exact: true });

async function check(page: Page) {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

test('a server sleeps, shows as asleep and can be stopped', async ({ page, fleet }) => {
	const server = await fleet.running();
	await page.goto(`/servers/${server.id}/settings`);

	const sleep = section(page, 'Sleep when empty');
	await sleep.getByRole('checkbox', { name: 'Sleep when nobody plays' }).click();
	await sleep.getByLabel('Minutes with nobody playing').fill('2');
	await sleep.getByRole('button', { name: 'Save' }).click();
	await expect(sleep).toContainText('A whole number from 5 to 1440.');
	await sleep.getByLabel('Minutes with nobody playing').fill('45');
	await sleep.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByText('Sleep setting saved')).toBeVisible();
	expect((await fleet.get(`/servers/${server.id}/sleep`)).after_minutes).toBe(45);
	await check(page);

	server.node.fake.sleep(server.id);
	await page.goto('/');
	await expect(listEntry(page, server.name)).toContainText('Asleep', soon);
	await page.goto(`/servers/${server.id}`);
	await expectState(page, 'Asleep');
	await expect(button(page, 'Start').first()).toBeEnabled();
	await button(page, 'Stop').first().click();
	await expectState(page, 'Offline');
});

test('files are imported over SFTP after the host key is confirmed', async ({ page, fleet }) => {
	const server = await fleet.running();
	await fleet.power(server, 'stop');
	await fleet.state(server, 'offline');
	server.node.fake.holdImports = true;
	await page.goto(`/servers/${server.id}/settings`);

	const files = section(page, 'Import files over SFTP');
	await files.getByLabel('Host').fill('old.example.com');
	await files.getByLabel('Username').fill('steve');
	await files.getByLabel('Password').fill('not-kept-anywhere');
	await files.getByRole('button', { name: 'Check host key' }).click();
	await expect(dialog(page)).toContainText(sourceHostKey);
	await check(page);

	await dialog(page).getByRole('button', { name: 'Replace files' }).click();
	await expect(dialog(page)).toContainText('Confirm that this is the key of your server.');
	await dialog(page).getByRole('checkbox', { name: 'This is the key of my server' }).click();
	await dialog(page).getByRole('textbox').fill(server.name);
	await dialog(page).getByRole('button', { name: 'Replace files' }).click();

	await expect(files).toContainText('Importing files, 50% done.', soon);
	await expect(files.getByRole('button', { name: 'Cancel the import' })).toBeVisible();
	await check(page);
	server.node.fake.finishImport(server.id, '');
	await expect(files).toContainText('Files were last imported', soon);
	await expect(files.getByLabel('Password')).toHaveValue('');
});

test('an admin clones a server that is off, and can call it off', async ({ page, fleet }) => {
	const node = await fleet.node();
	const server = await fleet.running(node);
	await page.goto(`/servers/${server.id}/settings`);
	const clone = section(page, 'Clone server');
	await expect(clone.getByRole('button', { name: 'Clone server' })).toBeDisabled();

	await fleet.power(server, 'stop');
	node.fake.holdPacking = true;
	await clone.getByRole('button', { name: 'Clone server' }).click();
	await expect(dialog(page)).toContainText('are not copied');
	await check(page);
	const name = `${server.name}-two`;
	await dialog(page).getByLabel('Name of the new server').fill(name);
	await dialog(page).getByRole('button', { name: 'Clone server' }).click();

	await expect(page.getByRole('heading', { level: 1, name })).toBeVisible(soon);
	await expect(page.getByText(/Copying files into this server, \d+% done/)).toBeVisible(soon);
	await check(page);
	await button(page, 'Cancel the copy').click();
	await dialog(page).getByRole('button', { name: 'Cancel the copy' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Servers' })).toBeVisible(soon);
	await expect(listEntry(page, name)).toHaveCount(0, soon);
});

test('several servers are stopped and commanded at once', async ({ page, fleet }) => {
	const node = await fleet.node();
	const first = await fleet.running(node);
	const second = await fleet.running(node);
	await page.goto('/');
	await button(page, 'Select').click();
	const picked = page.getByRole('group', { name: 'Selected servers' });
	for (const server of [first, second]) {
		await page.getByRole('checkbox', { name: `Select ${server.name}` }).click();
	}
	await expect(picked).toContainText('2 selected');
	await check(page);

	await picked.getByRole('button', { name: 'Stop' }).click();
	await expect(dialog(page)).toContainText(first.name);
	await expect(dialog(page)).toContainText(second.name);
	await dialog(page).getByRole('button', { name: 'Stop 2 servers' }).click();
	await expect(page.getByText('Stopped 2 servers.')).toBeVisible(soon);
	await fleet.state(first, 'offline');
	await fleet.state(second, 'offline');

	// A server that is off takes no command, and says so by name.
	await picked.getByRole('button', { name: 'Command' }).click();
	await dialog(page).getByLabel('Command').fill('say hello');
	await dialog(page).getByRole('button', { name: 'Send command' }).click();
	const failed = page.getByRole('list', { name: 'Failed servers' });
	await expect(failed.getByRole('listitem')).toHaveCount(2);
	await expect(failed).toContainText(first.name);
	await check(page);
});

test('the admin overview shows the totals and the nodes', async ({ page, fleet }) => {
	const server = await fleet.running();
	await page.goto('/admin/overview');
	await expect(page.getByRole('heading', { level: 1, name: 'Overview' })).toBeVisible();
	const node = page
		.getByRole('list', { name: 'Nodes' })
		.getByRole('listitem')
		.filter({ hasText: server.node.name });
	await expect(node).toContainText('1 server, 1 of');
	await expect(node).toContainText('given to servers');
	await check(page);
});

test('a database is exported and imported, and a broken export is not saved', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const database = {
		id: uuid(1),
		name: 's1_shop',
		note: '',
		username: 'u1',
		connect_from: '%',
		host: { id: uuid(2), name: 'db-1', address: 'db-1.example.com', port: 3306 },
		status: 'ready',
		size_bytes: 1000,
		created_at: '2026-01-01T00:00:00Z'
	};
	await mockApi(page, /\/databases$/, () => [
		200,
		{ items: [database], limit: 5, hosts: [database.host] }
	]);
	let dump = 'CREATE TABLE a (b int);\n';
	await page.route('**/databases/*/export', (route) =>
		route.fulfill({ contentType: 'application/sql', body: dump })
	);
	await page.route('**/databases/*/import', (route) =>
		route.fulfill({
			status: 422,
			contentType: 'application/problem+json',
			body: JSON.stringify({
				title: 'Invalid',
				status: 422,
				code: 'validation',
				detail: 'Statement 3 failed.',
				errors: [{ field: 'body', message: "Statement 3 failed: Table 'x' doesn't exist" }]
			})
		})
	);
	await page.goto(`/servers/${server.id}/databases`);
	await button(page, 'Details of s1_shop').click();

	await button(page, 'Export SQL').click();
	await expect(page.getByText('The export broke off before it was complete.')).toBeVisible();
	dump += '-- Complete\n';
	const download = page.waitForEvent('download');
	await button(page, 'Export SQL').click();
	const saved = await download;
	expect(saved.suggestedFilename()).toBe('s1_shop.sql');
	expect(readFileSync(await saved.path(), 'utf8')).toBe(dump);

	await page.getByLabel('SQL file to import').setInputFiles({
		name: 'dump.sql',
		mimeType: 'application/sql',
		buffer: Buffer.from('SELECT 1;')
	});
	await expect(page.getByText('Those before it stay done.')).toBeVisible();
	await check(page);
	await button(page, 'Run the file').click();
	await expect(page.getByText("Statement 3 failed: Table 'x' doesn't exist")).toBeVisible();
});
