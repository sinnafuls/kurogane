// The Databases page of design 14, and the admin's database hosts. Their endpoints are
// answered by the test.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	notFoundHeading,
	watchForProblems
} from './support/fixtures';
import { mockApi, uuid, type Answer, type Asked } from './support/mock';
import { expect, test } from './support/panel';

const hostRef = { id: uuid(20), name: 'db-1', address: 'db-1.example.com', port: 3306 };

const database = (n: number, name: string, more: object = {}) => ({
	id: uuid(n),
	name,
	note: 'Permissions and ranks',
	username: `u12_${n}`,
	connect_from: '%',
	host: hostRef,
	status: 'ready',
	size_bytes: 13_000_000,
	created_at: '2026-01-01T00:00:00Z',
	...more
});

async function mockDatabases(page: Page, change?: (asked: Asked) => Answer | undefined) {
	let items = [database(1, 's12_luckperms'), database(2, 's12_coreprotect', { size_bytes: null })];
	let limit = 5;
	let password = 'first-secret-password';
	return mockApi(page, /\/(databases|database-settings)(\/|$)/, (asked) => {
		const changed = change?.(asked);
		if (changed) return changed;
		const { method, path, body } = asked;
		const found = items.find((item) => path.includes(item.id));
		if (path.endsWith('/database-settings')) return [200, { limit: (limit = body.limit) }];
		if (path.endsWith('/databases')) {
			if (method === 'GET') return [200, { items, limit, hosts: [hostRef] }];
			const made = database(3, `s12_${body.name}`, { note: body.note });
			items = [...items, made];
			return [201, made];
		}
		if (path.endsWith('/password')) {
			if (method === 'POST') password = 'second-secret-password';
			return [200, { password }];
		}
		items = items.filter((item) => item !== found);
		return [204];
	});
}

const row = (page: Page, name: string) =>
	page.getByRole('list', { name: 'Databases' }).getByRole('listitem').filter({ hasText: name });
const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

test('details, the password on request, create, delete and the limit', async ({ page, fleet }) => {
	const server = await fleet.running();
	const problems = await watchForProblems(page);
	const asked = await mockDatabases(page);
	const passwords = () => asked.filter((one) => one.path.endsWith('/password'));
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Databases' }).filter({ visible: true }).first().click();

	await expect(page.getByText('2 of 5 used. On db-1.')).toBeVisible();
	await expect(row(page, 's12_coreprotect')).toContainText('Unknown');
	await button(page, 'Details of s12_luckperms').click();
	const details = page.getByRole('region', { name: 's12_luckperms' });
	await expect(details).toContainText('db-1.example.com:3306');
	await expect(details).toContainText('jdbc:mysql://db-1.example.com:3306/s12_luckperms');
	await expect(details).not.toContainText('first-secret-password');
	expect(passwords()).toHaveLength(0);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'Show password').click();
	await expect(details).toContainText('first-secret-password');
	await button(page, 'New password').click();
	await dialog(page).getByRole('button', { name: 'New password' }).click();
	await expect(details).toContainText('second-secret-password');
	await button(page, 'Hide password').click();
	await expect(details).not.toContainText('second-secret-password');

	await button(page, 'New database').click();
	await dialog(page).getByLabel('Name').fill('no spaces here');
	await dialog(page).getByRole('button', { name: 'Create database' }).click();
	await expect(dialog(page)).toContainText('letters, digits and underscores.');
	await dialog(page).getByLabel('Name').fill('shop');
	await dialog(page).getByRole('button', { name: 'Create database' }).click();
	await expect(row(page, 's12_shop')).toBeVisible();

	await button(page, 'Actions for s12_shop').click();
	await page.getByRole('menuitem', { name: 'Delete' }).click();
	await dialog(page).getByRole('textbox').fill('shop');
	await dialog(page).getByRole('button', { name: 'Delete database' }).click();
	await expect(dialog(page)).toContainText('That is not the name of this database.');
	await dialog(page).getByRole('textbox').fill('s12_shop');
	await dialog(page).getByRole('button', { name: 'Delete database' }).click();
	await expect(row(page, 's12_shop')).toHaveCount(0);
	expect(asked.find((one) => one.method === 'DELETE')!.body).toEqual({ name: 's12_shop' });

	await button(page, 'Change limit').click();
	await dialog(page).getByLabel('Limit').fill('2');
	await dialog(page).getByRole('button', { name: 'Save' }).click();
	await expect(page.getByText('The server has as many databases as it may.')).toBeVisible();
	await expect(button(page, 'New database')).toBeDisabled();
	expect(problems).toEqual([]);
});

test('a refusal of the host is said, and permissions are kept to', async ({
	page,
	fleet,
	another
}) => {
	const server = await fleet.running();
	await mockDatabases(page, ({ method, path }) => {
		if (method === 'POST' && path.endsWith('/databases')) {
			return [503, { code: 'unavailable', detail: 'The database host does not answer.' }];
		}
		return undefined;
	});
	await page.goto(`/servers/${server.id}/databases`);
	await button(page, 'New database').click();
	await dialog(page).getByLabel('Name').fill('shop');
	await dialog(page).getByRole('button', { name: 'Create database' }).click();
	await expect(dialog(page)).toContainText('The database host does not answer.');

	const reader = fleet.user();
	await fleet.share(server, reader, ['console.read', 'databases.read']);
	const other = await another(reader);
	await mockDatabases(other);
	await other.goto(`/servers/${server.id}/databases`);
	await button(other, 'Details of s12_luckperms').click();
	await expect(other.getByText('You may not see the password.')).toBeVisible();
	for (const name of ['New database', 'Change limit', 'New password', 'Show password']) {
		await expect(button(other, name)).toHaveCount(0);
	}
});

test('an admin adds, tests and deletes database hosts', async ({ page, fleet, another }) => {
	let hosts: any[] = [];
	const asked = await mockApi(page, /^\/admin\/database-hosts/, ({ method, path, body }) => {
		if (path.endsWith('/test')) {
			return [200, { ok: false, problem: 'Access denied.', version: null }];
		}
		if (method === 'GET') return [200, hosts];
		if (method === 'DELETE') return [409, 'host_in_use'];
		const { password, ...rest } = body;
		hosts = [{ ...rest, id: uuid(20), password_set: true, databases: 0, created_at: '' }];
		return [method === 'POST' ? 201 : 200, hosts[0]];
	});
	await page.goto('/admin/database-hosts');
	await expect(page.getByText('No database hosts')).toBeVisible();

	await button(page, 'Add host').click();
	await dialog(page).getByRole('button', { name: 'Add host' }).click();
	await expect(dialog(page).getByLabel('Name', { exact: true })).toBeFocused();
	await dialog(page).getByLabel('Name', { exact: true }).fill('db-1');
	await dialog(page).getByLabel('Address', { exact: true }).fill('10.0.0.5');
	await dialog(page).getByLabel('Username').fill('panel');
	await dialog(page).getByLabel('Password').fill('secret');
	await dialog(page).getByRole('button', { name: 'Add host' }).click();
	await expect(page.getByText('panel at 10.0.0.5:3306, encrypted')).toBeVisible();
	await expect(page.locator('body')).not.toContainText('secret');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'Test db-1').click();
	await expect(page.getByText('Access denied.')).toBeVisible();

	// Another address needs the password again.
	await button(page, 'Edit db-1').click();
	await expect(dialog(page).getByLabel('Password')).toHaveValue('');
	await dialog(page).getByLabel('Address', { exact: true }).fill('10.0.0.6');
	await dialog(page).getByRole('button', { name: 'Save changes' }).click();
	await expect(dialog(page)).toContainText('Enter it again for this connection.');
	await page.keyboard.press('Escape');
	expect(asked.filter((one) => one.method === 'PATCH')).toHaveLength(0);

	await button(page, 'Delete db-1').click();
	await dialog(page).getByRole('button', { name: 'Delete host' }).click();
	await expect(dialog(page)).toContainText('That host still has databases.');

	const other = await another(fleet.user());
	await other.goto('/admin/database-hosts');
	await expect(notFoundHeading(other)).toBeVisible();
});
