// Privacy mode and the question before a stop: what a person sets for one browser.
import { expect, listEntry, openServer, powerButton, soon, test } from './support/panel';
import { expectNoSeriousViolations, isPhone } from './support/fixtures';

test('privacy mode covers addresses until they are pointed at', async ({ page, fleet }) => {
	const server = await fleet.running();
	await page.goto('/account');
	await page.getByRole('switch', { name: 'Privacy mode' }).click();
	await expectNoSeriousViolations(page);

	// It outlasts a reload. The list on a phone has no addresses, so there it is the server's page.
	const place = isPhone(page) ? `/servers/${server.id}` : '/';
	await page.goto(place);
	const address = (
		isPhone(page) ? page.getByRole('banner') : listEntry(page, server.name)
	).getByText(server.address, { exact: true });
	await expect(address).toHaveCSS('color', 'rgba(0, 0, 0, 0)');
	if (!isPhone(page)) {
		await address.hover();
		await expect(address).not.toHaveCSS('color', 'rgba(0, 0, 0, 0)');
	}

	await page.goto('/account');
	await page.getByRole('switch', { name: 'Privacy mode' }).click();
	await page.goto(place);
	await expect(address).toBeVisible();
	await expect(address).not.toHaveCSS('color', 'rgba(0, 0, 0, 0)');
});

test('a stop and a restart ask first when that is turned on', async ({ page, fleet }) => {
	const server = await fleet.running();
	await page.goto('/account');
	await page.getByRole('switch', { name: 'Ask before a stop or restart' }).click();

	// From the menu in the list, which a phone does not have.
	const dialog = page.getByRole('alertdialog');
	if (isPhone(page)) {
		await openServer(page, server);
		await powerButton(page, 'Restart').click();
	} else {
		await page.goto('/');
		await page.getByRole('button', { name: `Actions for ${server.name}` }).click();
		await page.getByRole('menuitem', { name: 'Restart' }).click();
	}
	await expect(dialog).toContainText(`Restart ${server.name}?`);
	await dialog.getByRole('button', { name: 'Cancel' }).click();

	// From the server's own buttons.
	await openServer(page, server);
	await powerButton(page, 'Stop').click();
	await expect(dialog).toContainText(`Stop ${server.name}?`);
	await dialog.getByRole('button', { name: 'Cancel' }).click();
	await expect(dialog).toBeHidden();
	await fleet.state(server, 'running');

	await powerButton(page, 'Stop').click();
	await dialog.getByRole('button', { name: 'Stop server' }).click();
	await fleet.state(server, 'offline');
	await expect(powerButton(page, 'Start')).toBeVisible(soon);
});
