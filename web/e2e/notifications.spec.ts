// Notification targets, the panel's and a person's own, against the real panel. Nothing is
// sent anywhere: the only address that is tested cannot be looked up.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	notFoundHeading
} from './support/fixtures';
import { expect, soon, test } from './support/panel';

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

for (const own of [false, true]) {
	test(`${own ? 'a person’s own' : 'the panel’s'} webhook is added, tested, edited and deleted`, async ({
		page: admin,
		fleet,
		another
	}) => {
		const page = own ? await another(fleet.user()) : admin;
		const name = freshName('hook');
		await page.goto(own ? '/account' : '/admin/notifications');

		await button(page, 'Add notification').click();
		await expect(dialog(page).getByLabel('A node went offline')).toHaveCount(own ? 0 : 1);
		// The panel has no email set up.
		await expect(dialog(page).getByRole('option', { name: 'Email' })).toHaveCount(0);
		await dialog(page).getByLabel('Name').fill(name);
		await dialog(page).getByLabel('Discord webhook address').fill('https://example.invalid/x');
		await dialog(page).getByRole('button', { name: 'Add notification' }).click();
		// The panel's own words for why it is not one.
		await expect(dialog(page).getByLabel('Discord webhook address')).toHaveAttribute(
			'aria-invalid',
			'true'
		);

		await dialog(page).getByLabel('Send by').selectOption('webhook');
		await dialog(page)
			.getByLabel('Webhook address')
			.fill('https://hooks.example.invalid/in/s3cretTOKEN');
		await dialog(page).getByRole('button', { name: 'Add notification' }).click();
		await expect(page.getByRole('dialog', { name: 'Signing secret' })).toContainText('whsec_');
		await expectNoSeriousViolations(page);
		await button(page, 'Done').click();
		await expect(page.locator('body')).not.toContainText('whsec_');
		await expect(page.locator('body')).not.toContainText('s3cretTOKEN');
		const row = page.getByRole('listitem').filter({ hasText: name });
		await expect(row).toContainText('hooks.example.invalid');
		await expectNoSidewaysScrolling(page);
		await expectNoSeriousViolations(page);

		await button(page, `Test ${name}`).click();
		await expect(row.getByRole('status')).not.toContainText('Testing', soon);
		await expect(row.getByRole('status')).not.toBeEmpty();

		const on = page.getByRole('switch', { name: `${name} turned on` });
		await on.click();
		await expect(on).not.toBeChecked();

		await button(page, `Edit ${name}`).click();
		await dialog(page).getByLabel('A disk is nearly full').click();
		await dialog(page).getByRole('button', { name: 'Save changes' }).click();
		await expect(row).not.toContainText('A disk is nearly full');
		await expect(row).toContainText('A backup failed');

		await button(page, `Delete ${name}`).press('Enter');
		await dialog(page).getByRole('button', { name: 'Delete notification' }).click();
		await expect(row).toHaveCount(0);

		await page.goto(own ? '/account/activity' : '/admin/audit-log');
		for (const words of ['Added notification', 'Deleted notification']) {
			await expect(page.getByText(words).filter({ visible: true }).first()).toBeVisible();
		}
	});
}

test('only admins have the panel’s notifications', async ({ fleet, another }) => {
	const page = await another(fleet.user());
	await page.goto('/admin/notifications');
	await expect(notFoundHeading(page)).toBeVisible();
});
