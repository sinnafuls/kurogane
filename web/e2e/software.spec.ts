// A server's software and the changes made to it, as docs/api/changes.md describes them.
// The changes are rows put into the panel's database, which the panel then treats as its own.
// Only what needs the makers of the software is answered here.
import { randomUUID } from 'node:crypto';
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import {
	expect,
	openServer,
	powerButton,
	soon,
	test,
	type Fleet,
	type TestServer
} from './support/panel';

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const change = (page: Page, title: string) =>
	page.getByRole('region', { name: `Change: ${title}` });

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

/** A change as the panel would have stored it, with its ID. Rows sort by ID, as UUIDv7 do. */
function addChange(fleet: Fleet, server: TestServer, status: string, title: string): string {
	const time = Date.now().toString(16).padStart(12, '0');
	const id = `${time.slice(0, 8)}-${time.slice(8)}-7${randomUUID().slice(15)}`;
	const finished = ['succeeded', 'failed', 'rolled_back'].includes(status) ? 'now()' : 'NULL';
	psql(
		fleet.panel.databaseUrl,
		`INSERT INTO server_changes (id, server_id, kind, title, status, request, before, was_on,
			finished_at)
		SELECT '${id}', id, 'software', '${title}', '${status}', '{}',
			jsonb_build_object('template_id', template_id, 'image', image, 'command', NULL,
				'variables', '{}'::jsonb), true, ${finished}
		FROM servers WHERE id = '${server.id}'`
	);
	return id;
}

test('an open change holds the server on every page until it is cancelled', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	addChange(fleet, server, 'backing_up', 'Paper 1.21.4');

	await openServer(page, server);
	const shown = change(page, 'Paper 1.21.4');
	await expect(shown.getByRole('status')).toHaveText('Backing up', soon);
	await expect(powerButton(page, 'Stop')).toHaveAttribute('aria-disabled', 'true');
	await check(page);

	await page.goto(`/servers/${server.id}/settings`);
	await expect(shown).toBeVisible(soon);
	await expect(page.getByText('It cannot be reinstalled while a change')).toBeVisible();
	await button(page, 'More actions').click();
	await page.getByRole('menuitem', { name: 'Kill' }).click();
	await expect(page.getByRole('alertdialog')).toContainText('Paper 1.21.4, fails with it');
	await button(page, 'Cancel').click();

	await shown.getByRole('button', { name: 'Cancel the change' }).click();
	await expect(shown).toHaveCount(0, soon);
	await expect(powerButton(page, 'Stop')).toHaveAttribute('aria-disabled', 'false');
});

test('a failed change is rolled back to the backup made before it', async ({ page, fleet }) => {
	const server = await fleet.running();
	await fleet.post(`/servers/${server.id}/backups`, { name: 'before' }, 202);
	await expect
		.poll(async () => (await fleet.get(`/servers/${server.id}/backups`)).items[0]?.status, soon)
		.toBe('complete');
	const id = addChange(fleet, server, 'failed', 'Fabric 1.21.1');
	psql(
		fleet.panel.databaseUrl,
		`UPDATE backups SET change_id = '${id}' WHERE server_id = '${server.id}'`
	);

	await openServer(page, server);
	const shown = change(page, 'Fabric 1.21.1');
	await shown.getByRole('button', { name: 'Roll back Fabric 1.21.1' }).click(soon);
	const dialog = page.getByRole('alertdialog');
	await expect(dialog).toContainText('Everything that happened since that backup is lost.');
	await expect(dialog).toContainText(/until \d/);
	await check(page);
	await dialog.getByRole('button', { name: 'Roll back', exact: true }).click();
	await expect(dialog).toHaveCount(0, soon);

	await expect
		.poll(async () => (await fleet.get(`/servers/${server.id}/changes`))[0].status, soon)
		.toBe('rolled_back');
	await expect(shown).toHaveCount(0, soon);
});

test('the software is chosen, warned about and sent', async ({ page, fleet }) => {
	const server = await fleet.running();
	const software = `**/api/v1/servers/${server.id}/software`;
	await page.route(software, async (route) => {
		if (route.request().method() === 'GET') {
			return route.fulfill({
				json: {
					kind: 'paper',
					version: '1.21.4',
					loader: null,
					kinds: ['paper', 'fabric'],
					warning: null
				}
			});
		}
		expect(route.request().postDataJSON()).toEqual({
			kind: 'fabric',
			version: '1.20.4',
			accept_eula: false,
			start: true
		});
		return route.fulfill({
			status: 422,
			contentType: 'application/problem+json',
			json: {
				type: 'about:blank',
				title: 'Not valid',
				status: 422,
				code: 'validation_failed',
				detail: 'Not valid',
				errors: [{ field: 'version', message: 'There is no such version any more.' }]
			}
		});
	});
	await page.route(`${software}/*/versions*`, (route) =>
		route.fulfill({
			json: {
				versions: [
					{ version: '1.21.4', java: 21 },
					{ version: '1.20.4', java: 17 }
				],
				loaders: []
			}
		})
	);

	await openServer(page, server);
	await page.goto(`/servers/${server.id}/software`);
	await expect(page.getByRole('heading', { level: 2, name: 'Software' })).toBeVisible(soon);
	await expect(page.getByText('Cannot be told')).toBeVisible();
	await expect(page.getByText('Nothing has been changed yet.')).toBeVisible();
	await page.getByLabel('Software', { exact: true }).selectOption('fabric');
	await page.getByLabel('Minecraft version').selectOption('1.20.4');
	await expect(page.getByText('Worlds may not load.')).toBeVisible();
	// The server has accepted the EULA already.
	await expect(page.getByRole('checkbox', { name: 'I accept the Minecraft EULA' })).toHaveCount(0);
	await check(page);
	await button(page, 'Back up and install').click();
	await expect(page.getByText('There is no such version any more.')).toBeVisible();

	addChange(fleet, server, 'succeeded', 'Paper 1.21.4');
	await page.reload();
	await expect(page.getByRole('list', { name: 'Latest changes' })).toContainText('Done', soon);
});
