// The Backups page of design 12. The backup endpoints are answered by the test.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	notFoundHeading,
	watchForProblems
} from './support/fixtures';
import { mockApi, uuid, type Answer, type Asked } from './support/mock';
import { expect, soon, test } from './support/panel';

const backup = (n: number, name: string, more: object = {}) => ({
	id: uuid(n),
	name,
	status: 'complete',
	progress: null,
	locked: false,
	size_bytes: 4_509_715_660,
	sha256: 'a'.repeat(64),
	storage: null,
	scheduled: false,
	created_by: 'ironfox',
	log: null,
	created_at: new Date(Date.now() - 3_600_000).toISOString(),
	finished_at: new Date().toISOString(),
	...more
});

const job = (status: string) => ({
	id: uuid(99),
	kind: 'restore',
	status,
	progress: null,
	error: null
});

async function mockBackups(page: Page, change?: (asked: Asked) => Answer | undefined) {
	let items = [
		backup(1, 'Before the update', { locked: true }),
		backup(2, 'Nightly', { scheduled: true, created_by: null, log: 'Left out: session.lock' }),
		backup(3, 'Broken', { status: 'failed', size_bytes: null, log: 'The disk is full.' })
	];
	let settings = { storage: null as object | null, limit: 5, used: 2, choices: [] as object[] };
	settings.choices = [{ id: uuid(7), name: 'Offsite' }];
	return mockApi(page, /\/(backups|backup-settings|jobs)(\/|$)/, (asked) => {
		const changed = change?.(asked);
		if (changed) return changed;
		const { method, path, body } = asked;
		const found = items.find((item) => path.includes(item.id));
		if (path.includes('/jobs/')) return [200, job('succeeded')];
		if (path.endsWith('/backup-settings')) {
			if (method === 'PATCH') {
				const storage = body.storage_id ? { id: body.storage_id, name: 'Offsite' } : null;
				settings = { ...settings, storage, limit: body.limit ?? settings.limit };
			}
			return [200, settings];
		}
		if (path.endsWith('/backups')) {
			if (method === 'GET') return [200, { items, next_cursor: null }];
			const made = backup(4, body.name, { status: 'running', progress: 40, size_bytes: null });
			items = [made, ...items];
			return [202, { backup: made, job: job('pending') }];
		}
		if (path.endsWith('/cancel')) {
			items = items.filter((item) => item !== found);
			return [204];
		}
		if (path.endsWith('/restore')) return [202, { job: job('running') }];
		if (method === 'DELETE') {
			items = items.filter((item) => item !== found);
			return [204];
		}
		const next = { ...found!, ...body };
		items = items.map((item) => (item === found ? next : item));
		return [200, next];
	});
}

const row = (page: Page, name: string) =>
	page.getByRole('list', { name: 'Backups' }).getByRole('listitem').filter({ hasText: name });
const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const action = async (page: Page, name: string, item: string) => {
	await button(page, `Actions for ${name}`).click();
	await page.getByRole('menuitem', { name: item, exact: true }).click();
};

test('backups are listed, made, cancelled, renamed, locked and deleted', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const problems = await watchForProblems(page);
	const asked = await mockBackups(page);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Backups' }).filter({ visible: true }).first().click();

	await expect(row(page, 'Before the update')).toContainText('4.2 GB');
	await expect(row(page, 'Before the update')).toContainText('Manual, by ironfox. Locked');
	await expect(row(page, 'Nightly')).toContainText('Scheduled');
	await expect(row(page, 'Broken')).toContainText('Failed');
	await expect(page.getByText('2 of 5 kept.')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'View log of Broken').click();
	await expect(dialog(page)).toContainText('The disk is full.');
	await page.keyboard.press('Escape');

	await button(page, 'Create backup').click();
	await dialog(page).getByRole('button', { name: 'Create backup' }).click();
	await expect(dialog(page)).toContainText('Enter a name.');
	await dialog(page).getByLabel('Name').fill('By hand');
	await dialog(page).getByRole('button', { name: 'Create backup' }).click();
	await expect(row(page, 'By hand')).toContainText('40%');
	const created = asked.find((one) => one.method === 'POST')!;
	expect(created.headers['idempotency-key']).toBeTruthy();
	await button(page, 'Cancel By hand').click();
	await expect(row(page, 'By hand')).toHaveCount(0);

	// A locked backup is unlocked before it can be deleted.
	await button(page, 'Actions for Before the update').click();
	await expect(page.getByRole('menuitem', { name: 'Delete (unlock first)' })).toBeDisabled();
	await page.getByRole('menuitem', { name: 'Unlock', exact: true }).click();
	await expect(row(page, 'Before the update')).not.toContainText('Locked');

	await action(page, 'Nightly', 'Rename');
	await dialog(page).getByLabel('Name').fill('Weekly');
	await dialog(page).getByRole('button', { name: 'Save' }).click();
	await expect(row(page, 'Weekly')).toBeVisible();

	await action(page, 'Weekly', 'Delete');
	await dialog(page).getByRole('button', { name: 'Delete backup' }).click();
	await expect(row(page, 'Weekly')).toHaveCount(0);
	expect(problems).toEqual([]);
});

test('restoring needs the server off and its name, and settings are saved', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const asked = await mockBackups(page);
	await page.goto(`/servers/${server.id}/backups`);
	await expect(page.getByRole('link', { name: 'Download Nightly' })).toHaveAttribute(
		'href',
		`/api/v1/servers/${server.id}/backups/${uuid(2)}/content`
	);

	await button(page, 'Restore Nightly').click();
	await expect(dialog(page)).toContainText('Files made since are lost. The server must be off.');
	await expect(dialog(page)).toContainText('Stop the server first.');
	await expect(dialog(page).getByRole('button', { name: 'Restore' })).toBeDisabled();
	await fleet.power(server, 'stop');
	await expect(dialog(page).getByRole('button', { name: 'Restore' })).toBeEnabled(soon);

	await dialog(page).getByRole('textbox').fill('something else');
	await dialog(page).getByRole('button', { name: 'Restore' }).click();
	await expect(dialog(page)).toContainText('That is not the name of this server.');
	await dialog(page).getByRole('textbox').fill(server.name);
	await dialog(page).getByRole('button', { name: 'Restore' }).click();
	await expect(dialog(page)).toHaveCount(0);
	await expect(page.getByRole('alert').filter({ hasText: 'was restored' })).toBeVisible(soon);
	expect(asked.find((one) => one.path.endsWith('/restore'))!.body).toEqual({ name: server.name });

	await button(page, 'Backup settings').click();
	await dialog(page).getByLabel('Store new backups in').selectOption({ label: 'Offsite' });
	await dialog(page).getByLabel('Backups kept').fill('101');
	await dialog(page).getByRole('button', { name: 'Save' }).click();
	await expect(dialog(page)).toContainText('A whole number from 0 to 100.');
	await dialog(page).getByLabel('Backups kept').fill('7');
	await dialog(page).getByRole('button', { name: 'Save' }).click();
	await expect(page.getByText('2 of 7 kept.')).toBeVisible();
	expect(asked.findLast((one) => one.method === 'PATCH')!.body).toEqual({
		storage_id: uuid(7),
		limit: 7
	});
});

test('refusals, an offline node, loading errors and permissions', async ({
	page,
	fleet,
	another
}) => {
	// The panel notices a lost node on a 30 second sweep.
	test.setTimeout(90_000);
	const server = await fleet.running();
	let broken = true;
	await mockBackups(page, ({ method, path }) => {
		if (broken && method === 'GET' && path.endsWith('/backups')) return [503, 'unavailable'];
		if (method === 'POST' && path.endsWith('/backups')) return [409, 'backup_limit'];
		return undefined;
	});
	await page.goto(`/servers/${server.id}/backups`);
	await expect(page.getByRole('alert')).toContainText('Could not load the backups');
	broken = false;
	await button(page, 'Retry').click();
	await expect(row(page, 'Nightly')).toBeVisible();

	await button(page, 'Create backup').click();
	await dialog(page).getByLabel('Name').fill('One more');
	await dialog(page).getByRole('button', { name: 'Create backup' }).click();
	await expect(dialog(page)).toContainText('all of them are locked');
	await page.keyboard.press('Escape');

	server.node.fake.disconnect();
	await expect(page.getByText('The node is offline')).toBeVisible({ timeout: 45_000 });
	await expect(button(page, 'Create backup')).toBeDisabled();
	await expect(button(page, 'Restore Nightly')).toBeDisabled();
	await expect(page.getByRole('link', { name: 'Download Nightly' })).toHaveCount(0);

	const reader = fleet.user();
	await fleet.share(server, reader, ['console.read', 'backups.read']);
	const other = await another(reader);
	await mockBackups(other);
	await other.goto(`/servers/${server.id}/backups`);
	await expect(row(other, 'Nightly')).toBeVisible();
	for (const name of ['Create backup', 'Backup settings', 'Restore Nightly']) {
		await expect(button(other, name)).toHaveCount(0);
	}
	await expect(button(other, 'Actions for Nightly')).toHaveCount(0);

	const outsider = fleet.user();
	await fleet.share(server, outsider, ['console.read']);
	const third = await another(outsider);
	await third.goto(`/servers/${server.id}`);
	await expect(third.getByRole('link', { name: 'Backups' })).toHaveCount(0);
	await third.goto(`/servers/${server.id}/backups`);
	await expect(notFoundHeading(third)).toBeVisible();
});
