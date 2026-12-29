// The Schedules page of design 13. The schedule endpoints are answered by the test.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	watchForProblems
} from './support/fixtures';
import { mockApi, uuid, type Answer, type Asked } from './support/mock';
import { expect, test } from './support/panel';

const tomorrow = new Date(Date.now() + 86_400_000);
tomorrow.setUTCHours(12, 30, 0, 0);

const schedule = (n: number, name: string, cron: string, more: object = {}) => ({
	id: uuid(n),
	name,
	cron,
	time_zone: 'Asia/Tokyo',
	enabled: true,
	tasks: [{ kind: 'command', value: 'say restarting', delay_seconds: 0 }],
	next_at: tomorrow.toISOString(),
	last_run: null,
	created_at: '2026-01-01T00:00:00Z',
	...more
});

const run = (status: string, error: string | null = null) => ({
	id: uuid(50),
	status,
	scheduled_for: '2026-01-05T04:00:00Z',
	tasks_begun: 1,
	error,
	created_at: '2026-01-05T04:00:00Z',
	finished_at: '2026-01-05T04:00:01Z'
});

async function mockSchedules(page: Page, change?: (asked: Asked) => Answer | undefined) {
	let items = [
		schedule(1, 'Nightly restart', '0 4 * * *', {
			last_run: run('failed', 'The server was not running.'),
			tasks: [
				{ kind: 'command', value: 'say restarting', delay_seconds: 0 },
				{ kind: 'power', value: 'restart', delay_seconds: 60 }
			]
		}),
		schedule(2, 'Weekdays', '*/15 * * * 1-5'),
		schedule(3, 'Odd one', '0 4 13 * 5')
	];
	return mockApi(page, /\/schedules(\/|$)/, (asked) => {
		const changed = change?.(asked);
		if (changed) return changed;
		const { method, path, body } = asked;
		const found = items.find((item) => path.includes(item.id));
		if (path.endsWith('/schedules')) {
			if (method === 'GET') return [200, items];
			const made = { ...schedule(4, '', ''), ...body };
			items = [...items, made];
			return [201, made];
		}
		if (path.endsWith('/runs')) {
			return [
				200,
				[run('failed', 'The server was not running.'), { ...run('missed'), id: uuid(51) }]
			];
		}
		if (path.endsWith('/run')) return [202, run('running')];
		if (method === 'DELETE') {
			items = items.filter((item) => item !== found);
			return [204];
		}
		const next = { ...found!, ...body };
		if (!next.enabled) next.next_at = null as unknown as string;
		items = items.map((item) => (item === found ? next : item));
		return [200, next];
	});
}

const card = (page: Page, name: string) =>
	page
		.getByRole('listitem')
		.filter({ has: page.getByRole('heading', { level: 3, name, exact: true }) });
const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

test('schedules are shown, paused, run, edited, made and deleted', async ({ page, fleet }) => {
	const server = await fleet.running();
	const problems = await watchForProblems(page);
	const asked = await mockSchedules(page);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Schedules' }).filter({ visible: true }).first().click();

	const nightly = card(page, 'Nightly restart');
	await expect(nightly).toContainText('Every day at 04:00');
	// 12:30 UTC tomorrow is 21:30 in the schedule's zone, whatever the browser's is.
	await expect(nightly).toContainText('21:30');
	await expect(nightly).toContainText('+60 s');
	await expect(nightly).toContainText('The server was not running.');
	await expect(card(page, 'Weekdays').getByText('*/15 * * * 1-5')).toBeVisible();
	// Day of month and day of week together are not put into words.
	await expect(card(page, 'Odd one').getByText('0 4 13 * 5')).toHaveCount(1);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.getByRole('switch', { name: 'Nightly restart turned on' }).click();
	await expect(nightly).toContainText('Paused');
	await button(page, 'Run now, Nightly restart').click();
	await expect(page.getByText('Nightly restart is running')).toBeVisible();
	await button(page, 'Latest runs of Nightly restart').click();
	await expect(page.getByRole('list', { name: 'Latest runs of Nightly restart' })).toContainText(
		'Missed'
	);

	await button(page, 'New schedule').click();
	await dialog(page).getByLabel('Name').fill('Sunday');
	await dialog(page).getByLabel('Repeats').selectOption('week');
	await dialog(page).getByLabel('Day of the week').selectOption({ label: 'Sunday' });
	await dialog(page).getByLabel('Time', { exact: true }).fill('05:30');
	await expect(dialog(page)).toContainText('Every Sunday at 05:30.');
	await dialog(page).getByLabel('Time zone').selectOption('Europe/Berlin');
	await dialog(page).getByLabel('Command').fill('say backup');
	await dialog(page).getByRole('button', { name: 'Add task' }).click();
	await dialog(page).getByLabel('Action').nth(1).selectOption('backup');
	await dialog(page).getByLabel('Delay (s)').nth(1).fill('30');
	await dialog(page).getByRole('button', { name: 'Move task 2 up' }).press('Enter');
	await dialog(page).getByRole('button', { name: 'Create schedule' }).click();
	await expect(card(page, 'Sunday')).toContainText('Every Sunday at 05:30');
	expect(
		asked.find((one) => one.method === 'POST' && one.path.endsWith('/schedules'))!.body
	).toEqual({
		name: 'Sunday',
		cron: '30 5 * * 0',
		time_zone: 'Europe/Berlin',
		enabled: true,
		tasks: [
			{ kind: 'backup', value: 'Scheduled', delay_seconds: 30 },
			{ kind: 'command', value: 'say backup', delay_seconds: 0 }
		]
	});

	await button(page, 'Edit Weekdays').click();
	await expect(dialog(page).getByLabel('Cron')).toHaveValue('*/15 * * * 1-5');
	await dialog(page).getByRole('button', { name: 'Remove task 1' }).click();
	await dialog(page).getByRole('button', { name: 'Save changes' }).click();
	await expect(dialog(page)).toContainText('Add at least one task.');
	await page.keyboard.press('Escape');

	await button(page, 'Delete Odd one').click();
	await dialog(page).getByRole('button', { name: 'Delete schedule' }).click();
	await expect(card(page, 'Odd one')).toHaveCount(0);
	expect(problems).toEqual([]);
});

test('tasks follow the person’s permissions', async ({ fleet, another }) => {
	const server = await fleet.running();
	const writer = fleet.user();
	await fleet.share(server, writer, ['console.read', 'schedules.read', 'schedules.write']);
	const page = await another(writer);
	await mockSchedules(page);
	await page.goto(`/servers/${server.id}/schedules`);

	// The schedules send commands, which this person may not.
	await expect(button(page, 'Run now, Weekdays')).toBeDisabled();
	await expect(card(page, 'Weekdays')).toContainText('You may not');
	await button(page, 'Edit Weekdays').click();
	await expect(dialog(page).getByRole('button', { name: 'Save changes' })).toBeDisabled();
	await page.keyboard.press('Escape');

	await button(page, 'New schedule').click();
	await expect(dialog(page).getByRole('option', { name: /Run command/ })).toBeDisabled();
	await expect(dialog(page).getByRole('button', { name: 'Add task' })).toBeDisabled();
});

test('a cron the panel refuses is said beside the field', async ({ page, fleet }) => {
	// The panel notices a lost node on a 30 second sweep.
	test.setTimeout(90_000);
	const server = await fleet.running();
	let broken = true;
	await mockSchedules(page, ({ method, path }) => {
		if (broken && path.endsWith('/schedules') && method === 'GET') return [503, 'unavailable'];
		if (path.endsWith('/run')) return [409, 'conflict'];
		if (method === 'POST' && path.endsWith('/schedules')) {
			return [
				422,
				{ code: 'validation_failed', errors: [{ field: 'cron', message: 'Never comes.' }] }
			];
		}
		return undefined;
	});
	await page.goto(`/servers/${server.id}/schedules`);
	await expect(page.getByRole('alert')).toContainText('Could not load the schedules');
	broken = false;
	await button(page, 'Retry').click();
	await button(page, 'Run now, Weekdays').click();
	await expect(page.getByText('Weekdays is running already.')).toBeVisible();

	await button(page, 'New schedule').click();
	await dialog(page).getByLabel('Name').fill('Never');
	await dialog(page).getByLabel('Repeats').selectOption('custom');
	await dialog(page).getByLabel('Cron').fill('0 0 30 2 *');
	await dialog(page).getByLabel('Command').fill('say no');
	await dialog(page).getByRole('button', { name: 'Create schedule' }).click();
	await expect(dialog(page).getByLabel('Cron')).toBeFocused();
	await expect(dialog(page)).toContainText('Never comes.');

	server.node.fake.disconnect();
	await page.keyboard.press('Escape');
	await expect(page.getByText('The node is offline')).toBeVisible({ timeout: 45_000 });
});
