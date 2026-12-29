// Copying servers from a Pterodactyl panel, for admins.
import type { Page } from '@playwright/test';
import { password } from './support/env';
import { sourceHostKey } from './support/fake-node';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	notFoundHeading
} from './support/fixtures';
import { expect, soon, test } from './support/panel';
import { apiKey, pterodactyl } from './support/pterodactyl';

const press = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).click();

test('an admin copies servers from Pterodactyl, cancels one and forgets the key', async ({
	page,
	fleet
}) => {
	test.slow();
	const source = await pterodactyl(freshName('p'));
	const node = await fleet.node();
	node.fake.holdImports = true;
	const { off, running, suspended } = source.names;

	await page.goto('/admin/migrations');
	await page.getByLabel('Address of the panel').fill(source.url);
	await expect(page.getByText('unencrypted')).toBeVisible();
	await page.getByLabel('Account API key').fill(apiKey);
	await page.getByLabel("That administrator's password").fill(password);
	await press(page, 'Connect');

	await page.getByLabel('Copy from node').selectOption({ label: 'old-1 (old.example.test)' });
	await expect(page.getByRole('checkbox', { name: suspended })).toBeDisabled();
	await expect(page.getByText('It is suspended')).toBeVisible();
	// The states are asked for after the connection is made.
	await expect(page.getByText('State: running.')).toBeVisible(soon);
	await expect(page.getByText('no memory limit, 1 CPU core,')).toBeVisible();
	await page.getByRole('checkbox', { name: off }).check();
	await page.getByRole('checkbox', { name: running }).check();
	await page.getByLabel('Copy to node').selectOption(node.id);
	const copy = page.getByRole('button', { name: 'Copy 2 servers' });
	await expect(copy).toBeDisabled();
	await press(page, 'Get host key');
	await expect(page.getByText(sourceHostKey)).toBeVisible();
	await expect(page.getByText('ssh-keyscan -p 2022 localhost')).toBeVisible();
	await page.getByLabel('The source node shows the same fingerprint.').check();
	await copy.click();
	// What the source has no limit for, and that one runs, have to be answered first.
	await expect(page.getByLabel('Memory (GB)')).toHaveAttribute('aria-invalid', 'true');
	await page.getByLabel('Memory (GB)').fill('1');
	await page.getByRole('checkbox', { name: `Copy ${running} even if` }).check();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await copy.click();

	const accounts = page.getByRole('region', { name: 'Accounts that were made' });
	await expect(accounts).toContainText('/reset-password#', soon);
	await expect(
		accounts.getByRole('button', { name: `Copy link for ${source.owner}` })
	).toBeVisible();

	const item = (name: string) =>
		page
			.getByRole('listitem')
			.filter({ hasText: name })
			.filter({ hasNot: page.getByRole('checkbox') });
	await expect(item(off)).toContainText('Copying, 50%', soon);
	await expect(item(running)).toContainText('Copying, 50%', soon);
	await press(page, `Forget ${source.url}`);
	await press(page, 'Forget');
	await expect(page.getByRole('alertdialog')).toContainText('being copied');
	await press(page, 'Cancel');

	await press(page, `Cancel copying ${running}`);
	await expect(item(running)).toContainText('Cancelled', soon);
	const [{ servers }] = await fleet.get('/admin/migrations');
	const made = servers.find((server: { name: string }) => server.name === off).server_id;
	node.fake.finishImport(made, 'One link was left out.');
	await expect(item(off)).toContainText('Copied', soon);
	await item(off).getByText('Notes').click();
	await expect(item(off)).toContainText('One link was left out.');
	await expect(item(off).getByRole('link', { name: `Open ${off}` })).toHaveAttribute(
		'href',
		`/servers/${made}`
	);
	// Polling and finishing leave the links where they are, and leaving asks first.
	await expect(accounts).toContainText('/reset-password#');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await page.keyboard.press('Control+k');
	await page.getByRole('option', { name: 'Audit log' }).click();
	await expect(page.getByRole('alertdialog')).toContainText('only this once');
	await press(page, 'Stay');
	await press(page, 'I have saved them');
	await expect(accounts).toHaveCount(0);

	// A restart of the panel forgets the key; what was copied stays listed.
	await fleet.panel.stop();
	await fleet.panel.start();
	await page.reload();
	await expect(page.getByText('are not held any more')).toBeVisible();
	await expect(item(off)).toContainText('Copied');
	await press(page, `Forget ${source.url}`);
	await press(page, 'Forget');
	await expect(page.getByLabel('Address of the panel')).toBeVisible();

	await page.goto('/admin/audit-log');
	for (const said of ['Connected to another panel', 'Copied server', 'Made an account from']) {
		await expect(page.getByText(said).filter({ visible: true }).first()).toBeVisible();
	}
	source.close();
});

test('someone who is not an admin finds no migration page', async ({ page, fleet }) => {
	await fleet.signIn(fleet.user());
	await page.goto('/admin/migrations');
	await expect(notFoundHeading(page)).toBeVisible();
});
