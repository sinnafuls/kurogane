// The package that ships with the panel, installed and used with nothing mocked: the engine runs
// its module, and the browser loads its frames under the policy that the panel sends.
import { expect, soon, test } from './support/panel';

test('Quick commands is installed, and its chips reach the console', async ({ page, fleet }) => {
	const problems: string[] = [];
	page.on('console', (message) => {
		if (/content security policy|cors/i.test(message.text())) problems.push(message.text());
	});
	const server = await fleet.running();

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Quick commands' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Quick commands turned on' })).toBeChecked(soon);

	try {
		await page.goto(`/servers/${server.id}/extensions/quick-commands`);
		const manage = page.frameLocator('main iframe');
		await manage.getByRole('button', { name: 'Add chip' }).click(soon);
		await manage.getByLabel('Label').fill('Greet');
		await manage.getByLabel('Command', { exact: true }).fill('say hello {text}');
		await manage.getByRole('button', { name: 'Save' }).click();
		await expect(manage.getByRole('button', { name: 'Edit Greet' })).toBeVisible(soon);
		// Its own stylesheet and the panel's tokens, not the browser's defaults.
		const root = manage.locator('html');
		const shell = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
		await expect(root).toHaveCSS('background-color', shell);

		await page.goto(`/servers/${server.id}`);
		const row = page.getByTestId('console-extensions').frameLocator('iframe');
		await row.getByRole('button', { name: 'Greet' }).click(soon);
		await row.getByRole('textbox', { name: 'Text' }).fill('everyone');
		await row.getByRole('button', { name: 'Send' }).click();
		await expect
			.poll(() => server.node.fake.commands.map((command) => command.input), soon)
			.toContain('say hello everyone');
		expect(problems).toEqual([]);
	} finally {
		// The other tests of this worker expect a panel without extensions.
		await fleet.delete('/admin/extensions/quick-commands');
	}
});
