// Backup storage, the panel's and a person's own, and what the audit log says of the data
// pages. The endpoints are answered by the test.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	notFoundHeading
} from './support/fixtures';
import { mockApi, uuid } from './support/mock';
import { expect, test } from './support/panel';

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

async function mockStorage(page: Page, base: string) {
	let items: any[] = [];
	return mockApi(page, new RegExp(`^${base}`), ({ method, path, body }) => {
		if (path.endsWith('/test')) return [200, { ok: true, problem: null }];
		if (method === 'GET') return [200, items];
		if (method === 'DELETE') return [409, 'storage_in_use'];
		const { secret_access_key, ...rest } = body;
		if (rest.name === 'taken') return [409, 'name_taken'];
		const before = items[0];
		items = [{ ...before, id: uuid(30), secret_set: true, backups: 0, created_at: '', ...rest }];
		return [method === 'POST' ? 201 : 200, items[0]];
	});
}

for (const [where, path, api] of [
	['the panel’s', '/admin/backup-storage', '/admin/backup-storage'],
	['a person’s own', '/account', '/account/backup-storage']
]) {
	test(`${where} storage is added, tested, edited and refused deletion`, async ({
		page,
		fleet
	}) => {
		void fleet;
		const asked = await mockStorage(page, api);
		await page.goto(path);
		await expect(page.getByText('No storage yet.')).toBeVisible();

		await button(page, 'Add storage').click();
		await dialog(page).getByRole('button', { name: 'Add storage' }).click();
		await expect(dialog(page)).toContainText('Enter the secret key.');
		await dialog(page).getByLabel('Name').fill('Offsite');
		await dialog(page).getByLabel('Endpoint').fill('https://s3.example.com');
		await dialog(page).getByLabel('Region').fill('eu');
		await dialog(page).getByLabel('Bucket').fill('backups');
		await dialog(page).getByLabel('Access key ID').fill('AKIA');
		await dialog(page).getByLabel('Secret access key').fill('very-secret');
		await dialog(page).getByRole('button', { name: 'Add storage' }).click();
		await expect(page.getByText('Secret key set.')).toBeVisible();
		await expect(page.locator('body')).not.toContainText('very-secret');
		await expectNoSidewaysScrolling(page);
		await expectNoSeriousViolations(page);

		await button(page, 'Test Offsite').click();
		await expect(page.getByText('Writing, reading and deleting worked.')).toBeVisible();

		await button(page, 'Edit Offsite').click();
		await expect(dialog(page).getByLabel('Secret access key')).toHaveValue('');
		await dialog(page).getByLabel('Name').fill('taken');
		await dialog(page).getByRole('button', { name: 'Save changes' }).click();
		await expect(dialog(page)).toContainText('That name is taken.');
		await dialog(page).getByLabel('Name').fill('Offsite');
		await dialog(page).getByLabel('Endpoint').fill('https://other.example.com');
		await dialog(page).getByRole('button', { name: 'Save changes' }).click();
		await expect(dialog(page)).toContainText('Enter it again for the new endpoint.');
		await page.keyboard.press('Escape');
		// Only what changed is sent, and the secret not unless it was typed.
		expect(asked.findLast((one) => one.method === 'PATCH')!.body).toEqual({ name: 'taken' });

		await button(page, 'Delete Offsite').click();
		await dialog(page).getByRole('button', { name: 'Delete storage' }).click();
		await expect(dialog(page)).toContainText('Backups are stored there');
	});
}

test('only admins have the panel’s storage page', async ({ fleet, another }) => {
	const page = await another(fleet.user());
	await page.goto('/admin/backup-storage');
	await expect(notFoundHeading(page)).toBeVisible();
});

test('the audit log and a server’s activity say in words what was done with data', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const entry = (n: number, action: string, details: object, target = server.name) => ({
		id: uuid(n),
		action,
		actor: { kind: 'user', id: uuid(1), name: 'ironfox' },
		area: 'data',
		category: 'server',
		created_at: new Date().toISOString(),
		details,
		ip: null,
		target: { kind: 'server', id: server.id, name: target }
	});
	const items = [
		entry(10, 'backup.update', { name: 'Nightly', locked: true }),
		entry(11, 'backup.settings', { storage: null }),
		entry(12, 'schedule.update', { name: 'Restart', enabled: false }),
		entry(13, 'database.password_view', { name: 's12_shop' }),
		entry(14, 'database.settings', { limit: 3 }),
		entry(15, 'backup.create', { name: 'Auto', schedule: 'Nightly run' })
	];
	const panel = [
		entry(16, 'database_host.create', {}, 'db-1'),
		entry(17, 'backup_storage.delete', {}, 'Offsite'),
		items[3]
	];
	await mockApi(page, /\/(audit-log|activity)$/, ({ path }) => {
		const shown = path.startsWith('/admin/') ? panel : items;
		return [200, { items: shown, next_cursor: null, total: shown.length }];
	});
	const said = async (texts: string[]) => {
		for (const words of texts) {
			await expect(page.getByText(words).filter({ visible: true }).first()).toBeVisible();
		}
	};

	await page.goto(`/servers/${server.id}/activity`);
	await said([
		'Locked',
		'the node’s own disk',
		'Paused',
		'Saw the password of a database',
		'Limit 3',
		'Schedule: Nightly run'
	]);
	await expect(page.getByRole('radio', { name: 'Data' }).or(button(page, 'Data'))).toBeVisible();
	await page.goto('/admin/audit-log');
	await said(['Added database host', 'db-1', 'Deleted backup storage', 's12_shop']);
});
