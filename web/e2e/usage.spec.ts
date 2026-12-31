// The Usage page: history charts and resource alerts, against the panel and a fake node.
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, soon, test, type Panel, type TestServer } from './support/panel';

const chart = (page: Page, name: string) => page.getByRole('region', { name, exact: true });
const alerts = (page: Page) => page.getByRole('list', { name: 'Alerts' }).getByRole('listitem');
const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string | RegExp) =>
	page.getByRole('button', { name, exact: typeof name === 'string' });

/** A day and a week of readings with two hours missing, and a crash among them. */
function seed(panel: Panel, server: TestServer) {
	psql(
		panel.databaseUrl,
		`INSERT INTO resource_samples
		SELECT '${server.id}', s.step, at, 6, 60 + 40 * sin(n / 40.0), 90 + 60 * sin(n / 40.0),
			1073741824 + (n % 300) * 1048576, 1610612736, 2000 + (n % 50) * 100, 3221225472 + n * 100000
		FROM (VALUES (60, interval '23 hours'), (300, interval '6 days')) s (step, kept),
			LATERAL generate_series(date_trunc('hour', now()) - s.kept,
				now() - interval '10 minutes', make_interval(secs => s.step)) at,
			LATERAL (SELECT (extract(epoch FROM at) / s.step)::bigint % 100000 AS n) x
		WHERE at NOT BETWEEN now() - interval '10 hours' AND now() - interval '8 hours'
		ON CONFLICT DO NOTHING;
		INSERT INTO resource_marks (server_id, at, kind, exit_code)
		VALUES ('${server.id}', now() - interval '12 hours', 'crashed', 137),
			('${server.id}', now() - interval '11 hours', 'started', NULL),
			('${server.id}', now() - interval '5 hours', 'stopped', NULL)`
	);
}

test('usage is charted over three ranges and an alert is added, changed and deleted', async ({
	page,
	fleet,
	panel
}) => {
	const server = await fleet.running();
	seed(panel, server);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Usage' }).filter({ visible: true }).first().click();

	for (const name of ['CPU', 'Memory', 'Network', 'Disk']) {
		await expect(chart(page, name)).toBeVisible(soon);
	}
	const cpu = chart(page, 'CPU');
	await expect(cpu).toContainText('Limit 200%');
	await expect(chart(page, 'Network')).not.toContainText('Limit');
	// The missing hours cut the line in two, and each kind of mark has its own sign.
	const line = await cpu.locator('[data-line="average"]').getAttribute('d');
	expect(line?.match(/M/g)?.length).toBeGreaterThan(1);
	for (const kind of ['crashed', 'started', 'stopped']) {
		await expect(cpu.locator(`[data-mark="${kind}"]`).first()).toBeAttached();
	}
	const marks = page.getByRole('list', { name: 'Starts, stops and crashes' });
	await expect(marks).toContainText('Crashed with exit code 137');

	// From the keyboard, by pointer and by touch.
	const slider = page.getByRole('slider', { name: 'CPU over time' });
	await slider.focus();
	const last = Number(await slider.getAttribute('aria-valuenow'));
	await slider.press('ArrowLeft');
	await expect(slider).toHaveAttribute('aria-valuenow', String(last - 1));
	await slider.press('Home');
	await expect(slider).toHaveAttribute('aria-valuenow', '0');
	await slider.click();
	await expect(slider).not.toHaveAttribute('aria-valuenow', '0');
	await expect(slider).toHaveAttribute('aria-valuetext', /%, highest \d+%/);

	for (const range of ['Week', '90 days', 'Day']) {
		const asked = page.waitForResponse((reply) => reply.url().includes('/history?range='));
		await button(page, range).click();
		expect((await asked).status()).toBe(200);
		await expect(button(page, range)).toHaveAttribute('aria-pressed', 'true');
		await expect(cpu).toBeVisible();
	}

	// Nobody would hear of an alert yet.
	await expect(page.getByText('wants these alerts')).toBeVisible();
	await expect(page.getByRole('link', { name: 'Add one' })).toHaveAttribute(
		'href',
		/(account|notifications)$/
	);
	await expect(page.getByText('This server has no alerts.')).toBeVisible();
	await button(page, 'Add alert').click();
	await dialog(page).getByLabel('Metric').selectOption('memory');
	await dialog(page).getByLabel('Percent of the limit').fill('101');
	await dialog(page).getByRole('button', { name: 'Add alert' }).click();
	await expect(dialog(page)).toContainText('A whole number from 1 to 100.');
	await dialog(page).getByLabel('Percent of the limit').fill('80');
	await dialog(page).getByRole('button', { name: 'Add alert' }).click();
	await expect(alerts(page)).toContainText('Memory at 80% or more of the limit for 5 minutes');
	await expect(alerts(page)).toContainText('Not active');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	psql(
		panel.databaseUrl,
		`INSERT INTO notification_states (event, subject_id)
		SELECT 'resource.high', id FROM resource_alerts WHERE server_id = '${server.id}'`
	);
	await page.reload();
	await expect(alerts(page).getByText('Active', { exact: true })).toBeVisible(soon);

	// From the keyboard: on a phone the last toast may lie over a button.
	await button(page, /^Edit alert on Memory/).press('Enter');
	await dialog(page).getByLabel('Minutes').fill('10');
	await button(page, 'Save').click();
	await expect(alerts(page)).toContainText('for 10 minutes');
	await expect(alerts(page)).toContainText('Not active');

	await page.getByRole('switch', { name: /^On: Memory/ }).press('Space');
	await expect(alerts(page)).toContainText('Off');

	await button(page, /^Delete alert on Memory/).press('Enter');
	await dialog(page).getByRole('button', { name: 'Delete alert' }).click();
	await expect(page.getByText('This server has no alerts.')).toBeVisible();
});

test('someone who may only read the console sees usage and changes no alert', async ({
	fleet,
	another
}) => {
	const server = await fleet.running();
	const login = fleet.user();
	await fleet.share(server, login, ['console.read']);
	const theirs = await another(login);
	await theirs.goto(`/servers/${server.id}/usage`);
	await expect(chart(theirs, 'CPU')).toBeVisible(soon);
	await expect(theirs.getByText('This server has no alerts.')).toBeVisible();
	await expect(button(theirs, 'Add alert')).toHaveCount(0);
	await expect(theirs.getByText('the server’s owner and of the panel')).toBeVisible();
});
