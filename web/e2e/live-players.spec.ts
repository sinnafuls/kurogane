// The bundled Live players, installed and used with a node played by the test: the row under the
// console, the page of the server, and a name that looks like markup.
import { expect, soon, test } from './support/panel';

test('Live players shows who the game says is playing', async ({ page, fleet }) => {
	const server = await fleet.running();
	server.node.fake.game = {
		online: 2,
		max: 64,
		map: 'world',
		players: ['Steve', '<img src=x>']
	};

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Live players' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Live players turned on' })).toBeChecked(soon);

	try {
		await page.goto(`/servers/${server.id}`);
		const row = page.getByTestId('console-extensions').frameLocator('iframe');
		await expect(row.getByText('2 / 64')).toBeVisible(soon);
		await expect(row.getByText('world')).toBeVisible();
		await expect(row.getByText('Steve')).toBeHidden();
		await row.getByRole('button', { name: 'Show names' }).click();
		await expect(row.getByRole('listitem')).toHaveText(['Steve', '<img src=x>']);
		await expect(row.locator('img')).toHaveCount(0);

		await page.goto(`/servers/${server.id}/extensions/live-players`);
		const tab = page.frameLocator('main iframe');
		await expect(tab.getByRole('heading', { name: 'Players: 2 / 64' })).toBeVisible(soon);
		await expect(tab.getByRole('listitem')).toHaveText(['Steve', '<img src=x>']);
		// The template says how this game is asked, so there is nothing to choose.
		await expect(tab.getByLabel('Protocol')).toBeHidden();
	} finally {
		// The other tests of this worker expect a panel without extensions.
		await fleet.delete('/admin/extensions/live-players');
	}
});
