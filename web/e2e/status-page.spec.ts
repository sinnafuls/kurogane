// Status page as it ships, with nothing mocked: an admin sets it up in the extension's frame, and
// someone without an account reads it at /status.
import { psql } from './support/backend';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, soon, test } from './support/panel';

test('an admin chooses what the public reads at /status', async ({
	page,
	fleet,
	panel,
	browser
}, info) => {
	const problems: string[] = [];
	page.on('console', (message) => {
		if (/content security policy|cors/i.test(message.text())) problems.push(message.text());
	});
	const server = await fleet.running();
	const visitors = await browser.newContext({ baseURL: panel.url });
	const visitor = await visitors.newPage();
	const notFound = visitor.getByRole('heading', { level: 1, name: 'Page not found' });

	// Without the extension there is no page.
	await visitor.goto('/status');
	await expect(notFound).toBeVisible(soon);

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Status page' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Status page turned on' })).toBeChecked(soon);

	try {
		await page.goto('/admin/extensions/status-page');
		const form = page.frameLocator('main iframe');
		await form.getByLabel('The page is on').check(soon);
		await form.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(form.getByText('Write a title.')).toBeVisible(soon);
		await form.getByLabel('Title', { exact: true }).fill('Our servers');
		await form.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(form.locator('#saved')).toHaveText('Saved.', soon);

		// On, and nothing chosen.
		await visitor.goto('/status');
		await expect(visitor.getByRole('heading', { level: 1, name: 'Our servers' })).toBeVisible(soon);
		await expect(visitor.getByText('No servers are shown here.')).toBeVisible();
		await expect(visitor.locator('meta[name="robots"]')).toHaveAttribute('content', 'noindex');

		await form.getByLabel('Text under the title').fill('**Not bold**, <b>nor this</b>.');
		await form.getByLabel('Let search engines list the page').check();
		await form.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(form.locator('#saved')).toHaveText('Saved.', soon);

		await form.getByLabel('Add a server').fill(server.name);
		await form.getByRole('button', { name: `Add ${server.name}` }).click(soon);
		// The label is never suggested.
		const label = form.getByLabel(`Label for ${server.name}`);
		await expect(label).toHaveValue('');
		await expect(label).toBeFocused();
		await form.getByRole('button', { name: 'Save servers' }).click();
		await expect(form.getByText('Write what the public sees.')).toBeVisible(soon);
		await label.fill('Survival world, the one with the rather long name for a narrow screen');
		await label.fill('Survival');
		await form.getByRole('button', { name: 'Save servers' }).click();
		await expect(form.locator('#servers-saved')).toHaveText('Saved.', soon);

		await visitor.reload();
		await expect(visitor.getByRole('heading', { level: 3, name: 'Survival' })).toBeVisible(soon);
		await expect(visitor.getByText('No counts yet', { exact: true })).toBeVisible();

		// Counts of the days before, which would take three months to collect.
		psql(
			panel.databaseUrl,
			`INSERT INTO status_days (server_id, day, up_minutes, down_minutes)
			SELECT server_id, (now() AT TIME ZONE 'utc')::date - back,
				CASE back WHEN 3 THEN 1400 WHEN 20 THEN 700 ELSE 1440 END,
				CASE back WHEN 3 THEN 40 WHEN 20 THEN 740 ELSE 0 END
			FROM status_servers, generate_series(1, 89) AS back
			ON CONFLICT DO NOTHING`
		);
		await form.getByRole('button', { name: 'New incident' }).click();
		await form.getByRole('button', { name: 'Publish' }).click();
		await expect(form.getByText('Write what happened.')).toBeVisible(soon);
		await form.getByLabel('What it is about').fill('Slow logins');
		await form.getByLabel('What visitors read').fill('We are looking into it.');
		await form.getByRole('button', { name: 'Publish' }).click();
		await expect(form.getByRole('button', { name: 'Add an update to Slow logins' })).toBeVisible(
			soon
		);
		await info.attach('admin', { body: await page.screenshot({ fullPage: true }) });
		// Saving drops the kept answer.
		await form.getByLabel('Show planned maintenance').check();
		await form.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(form.locator('#saved')).toHaveText('Saved.', soon);

		await visitor.reload();
		await expect(visitor.getByRole('heading', { level: 3, name: 'Slow logins' })).toBeVisible(soon);
		await expect(visitor.getByText('**Not bold**, <b>nor this</b>.')).toBeVisible();
		await expect(visitor.locator('meta[name="robots"]')).toHaveCount(0);
		await expect(
			visitor.getByRole('img', { name: /^Survival: 9\d(\.\d+)?% uptime/ })
		).toBeVisible();
		await visitor.getByText('Days with downtime (2)').click();
		await expect(visitor.getByText(/: 48\.61%/)).toBeVisible();
		await expect(visitor.getByText(server.name)).toHaveCount(0);
		expect(await visitors.cookies()).toEqual([]);

		for (const theme of ['light', 'dark']) {
			await visitor.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
			await visitor.reload();
			await expect(visitor.getByRole('heading', { level: 3, name: 'Survival' })).toBeVisible(soon);
			await expectNoSeriousViolations(visitor);
			await info.attach(`public-${theme}`, {
				body: await visitor.screenshot({ fullPage: true })
			});
			const size = visitor.viewportSize()!;
			await visitor.setViewportSize({ width: 360, height: 800 });
			await expectNoSidewaysScrolling(visitor);
			await info.attach(`public-360-${theme}`, {
				body: await visitor.screenshot({ fullPage: true })
			});
			await visitor.setViewportSize(size);
		}

		await visitor.route('**/api/v1/status', (route) => route.abort());
		await visitor.reload();
		await expect(
			visitor.getByRole('heading', { level: 1, name: 'The panel cannot be reached' })
		).toBeVisible(soon);
		await visitor.unroute('**/api/v1/status');
		await visitor.getByRole('button', { name: 'Try again' }).click();
		await expect(visitor.getByRole('heading', { level: 3, name: 'Survival' })).toBeVisible(soon);

		// Turned off by an admin, it is gone at once.
		await form.getByLabel('The page is on').uncheck();
		await form.getByRole('button', { name: 'Save', exact: true }).click();
		await expect(form.locator('#saved')).toHaveText('Saved.', soon);
		await visitor.reload();
		await expect(notFound).toBeVisible(soon);
		expect(problems).toEqual([]);
	} finally {
		await fleet.delete('/admin/extensions/status-page');
		await visitors.close();
	}
});
