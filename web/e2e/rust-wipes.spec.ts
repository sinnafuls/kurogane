// Rust wipes as it ships, installed and used with nothing mocked but the node: the files are
// listed, confirmed, backed up and removed, and the change can be rolled back.
import { expect, soon } from './support/panel';
import { addTemplate, templateYaml, test } from './support/templates';

test('a map wipe lists its files, asks, backs up and removes them', async ({
	page,
	fleet
}, info) => {
	const problems: string[] = [];
	page.on('console', (message) => {
		if (/content security policy|cors/i.test(message.text())) problems.push(message.text());
	});
	const yaml = templateYaml('Rusty').replace('[tiny-game]', '[rust]');
	const template = await addTemplate(fleet, yaml);
	const server = await fleet.running(undefined, template.id);
	const fake = server.node.fake;
	const world = ['server/my/a.1000.map', 'server/my/a.1000.sav'];
	const kept = 'server/my/player.blueprints.5.db';
	for (const path of [...world, kept]) fake.put(server.id, path, 'data');

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Rust wipes' }).click();
	// What it can remove is read before it is approved.
	await expect(page.getByRole('dialog').getByText('server/*/*.map').first()).toBeVisible(soon);
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Rust wipes turned on' })).toBeChecked(soon);

	try {
		await page.goto(`/servers/${server.id}/extensions/rust-wipes`);
		const wipes = page.frameLocator('main iframe');
		await wipes.getByRole('button', { name: 'Show files: Map wipe' }).click(soon);
		const files = wipes.getByRole('list', { name: 'Files that would be removed' });
		await expect(files).toContainText(world[0]!, soon);
		await expect(files).toContainText(world[1]!);
		await expect(files).not.toContainText(kept);

		for (const theme of ['light', 'dark']) {
			await page.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
			await page.setViewportSize({ width: 360, height: 800 });
			await page.reload();
			await wipes.getByRole('button', { name: 'Show files: Map wipe' }).click(soon);
			await expect(files).toBeVisible(soon);
			const wider = await wipes
				.locator('html')
				.evaluate((root) => root.scrollWidth - root.clientWidth);
			expect(wider).toBe(0);
			await info.attach(`confirm-${theme}`, { body: await page.screenshot({ fullPage: true }) });
		}
		expect(fake.file(server.id, world[0]!)).toBeDefined();

		await wipes.getByRole('button', { name: 'Back up and remove' }).click();
		await expect(wipes.getByRole('status')).toContainText('has begun', soon);
		await expect.poll(() => fake.file(server.id, world[0]!), soon).toBeUndefined();
		expect(fake.file(server.id, world[1]!)).toBeUndefined();
		expect(fake.file(server.id, kept)).toBeDefined();

		const change = page.getByRole('region', { name: 'Map wipe' });
		await expect(change.getByRole('button', { name: /roll back/i })).toBeVisible(soon);
		await change.getByText('Removed files').click();
		await expect(change).toContainText(world[0]!);
		await info.attach('done', { body: await page.screenshot({ fullPage: true }) });
		expect(problems).toEqual([]);
	} finally {
		await fleet.delete('/admin/extensions/rust-wipes');
	}
});
