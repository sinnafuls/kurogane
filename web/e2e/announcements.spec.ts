// Announcements as it ships, installed and used with nothing mocked: an admin announces to a node,
// a person with a server there sees it and closes it, and another person sees nothing.
import { expect, soon, test } from './support/panel';

test('an announcement to a node reaches only those with a server there', async ({
	page,
	fleet,
	another
}, info) => {
	const problems: string[] = [];
	page.on('console', (message) => {
		if (/content security policy|cors/i.test(message.text())) problems.push(message.text());
	});
	const server = await fleet.running();
	const owner = fleet.user();
	const other = fleet.user();
	fleet.give(server, owner);

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Announcements' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Announcements turned on' })).toBeChecked(soon);

	try {
		await page.goto('/admin/extensions/announcements');
		const form = page.frameLocator('main iframe');
		await form.getByRole('button', { name: 'New announcement' }).click(soon);
		await form.getByRole('button', { name: 'Save' }).click();
		await expect(form.getByText('Write a title.')).toBeVisible(soon);
		await form.getByLabel('Kind').selectOption('maintenance');
		await form.getByLabel('Title').fill('Disk swap tonight');
		await form
			.getByLabel('Text', { exact: true })
			.fill(
				'Back **within an hour**. <b>Save</b> your work, see [status](https://status.example).'
			);
		await form.getByLabel('Who sees it').selectOption({ label: server.node.name });
		await info.attach('form', { body: await page.screenshot({ fullPage: true }) });
		await form.getByRole('button', { name: 'Save' }).click();
		await expect(form.getByRole('button', { name: 'End now Disk swap tonight' })).toBeVisible(soon);
		await info.attach('list', { body: await page.screenshot({ fullPage: true }) });

		const theirs = await another(owner);
		await theirs.goto('/');
		const banner = theirs.getByRole('region', { name: 'Announcements' });
		await expect(banner).toContainText('Maintenance: Disk swap tonight', soon);
		await expect(banner.locator('strong', { hasText: 'within an hour' })).toBeVisible();
		await expect(banner).toContainText('<b>Save</b> your work');
		await expect(banner.getByRole('link', { name: 'status' })).toHaveAttribute(
			'rel',
			'noopener noreferrer'
		);
		for (const theme of ['light', 'dark']) {
			await theirs.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
			await theirs.reload();
			await expect(banner).toBeVisible(soon);
			await info.attach(`banner-${theme}`, { body: await theirs.screenshot() });
		}

		const nobody = await another(other);
		const asked = nobody.waitForResponse('**/api/v1/banners');
		await nobody.goto('/');
		expect(await (await asked).json()).toEqual([]);
		await expect(nobody.getByRole('region', { name: 'Announcements' })).toBeHidden();

		const dismiss = banner.getByRole('button', { name: 'Dismiss: Disk swap tonight' });
		await dismiss.focus();
		await theirs.keyboard.press('Enter');
		await expect(banner).toBeHidden(soon);
		await theirs.reload();
		await expect(theirs.getByRole('heading', { level: 1 })).toBeVisible(soon);
		await expect(banner).toBeHidden();

		// Three are shown, and the rest are behind a count.
		const from = new Date(Date.now() - 60_000).toISOString();
		const until = new Date(Date.now() + 3_600_000).toISOString();
		for (const kind of ['info', 'warning', 'info', 'maintenance']) {
			const input = { audience: { to: 'all' }, kind, title: `One ${kind}`, text: '', from, until };
			const path = '/admin/extensions/announcements/call';
			await fleet.post(path, { method: 'save', input }, 200);
		}
		await theirs.reload();
		await expect(banner.getByRole('listitem')).toHaveCount(3, soon);
		await banner.getByRole('button', { name: '1 more announcement' }).click();
		await expect(banner.getByRole('listitem')).toHaveCount(4);
		await info.attach('banner-many', { body: await theirs.screenshot({ fullPage: true }) });
		// The console's page fills the window: the banners take their height from it, not more.
		await theirs.goto(`/servers/${server.id}`);
		await expect(banner).toBeVisible(soon);
		await info.attach('banner-console', { body: await theirs.screenshot() });

		await form.getByRole('button', { name: 'End now Disk swap tonight' }).click();
		await expect(form.getByRole('heading', { name: 'Over' })).toBeVisible(soon);
		await form.getByRole('button', { name: 'Delete Disk swap tonight' }).click();
		await form.getByRole('button', { name: 'Delete Disk swap tonight' }).click();
		await expect(form.getByRole('button', { name: 'Edit Disk swap tonight' })).toBeHidden(soon);
		await info.attach('list-after', { body: await page.screenshot({ fullPage: true }) });
		expect(problems).toEqual([]);
	} finally {
		// The other tests of this worker expect a panel without extensions.
		await fleet.delete('/admin/extensions/announcements');
	}
});
