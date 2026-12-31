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
	trigger: 'time',
	cron,
	time_zone: 'Asia/Tokyo',
	conditions: [],
	cooldown_seconds: null,
	runs_per_hour: null,
	held: false,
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
	await expect(dialog(page).getByRole('option', { name: /Create backup/ })).toBeDisabled();
	// A webhook does nothing to the server, so it needs no more than to write schedules.
	await expect(dialog(page).getByLabel('Action')).toHaveValue('webhook');
	await expect(dialog(page).getByRole('button', { name: 'Add task' })).toBeEnabled();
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

test('an automation is made, shows its secret once and says why it is held', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const problems = await watchForProblems(page);
	const held = schedule(1, 'Restart on crash', '', {
		trigger: 'server.crashed',
		cron: null,
		time_zone: null,
		conditions: [{ kind: 'exit_code', is: 'nonzero' }],
		cooldown_seconds: 600,
		runs_per_hour: 3,
		held: true,
		next_at: null,
		tasks: [
			{
				id: uuid(60),
				kind: 'webhook',
				value: '',
				address_hint: 'hooks.example.test …abcd',
				delay_seconds: 0
			},
			{ id: uuid(61), kind: 'power', value: 'start', delay_seconds: 30 }
		]
	});
	let items: object[] = [held];
	const asked = await mockApi(page, /\/schedules(\/|$)/, ({ method, body }) => {
		if (method === 'GET') return [200, items];
		if (method === 'PATCH') {
			items = [{ ...held, ...body, held: false }];
			return [200, items[0]];
		}
		if (body?.name === 'Refused') {
			const errors = [{ field: 'tasks.0.value', message: 'Not that address.' }];
			return [422, { code: 'validation_failed', errors }];
		}
		const made = {
			...schedule(2, '', ''),
			...body,
			next_at: null,
			tasks: [{ id: uuid(62), kind: 'webhook', value: '', delay_seconds: 0 }]
		};
		items = [...items, made];
		const task = { ...made.tasks[0], secret: 'whsec_c2VjcmV0' };
		return [201, { ...made, tasks: [task] }];
	});
	await page.goto(`/servers/${server.id}/schedules`);

	const restart = card(page, 'Restart on crash');
	await expect(restart).toContainText('When the server crashes');
	await expect(restart).toContainText('The exit code is not 0');
	await expect(restart).toContainText('3 an hour');
	await expect(restart).toContainText('hooks.example.test …abcd');
	await expect(restart.getByText('Held', { exact: true })).toBeVisible();
	await expect(restart).toContainText('The server crashed again each of the last 3 times');
	for (const theme of ['light', 'dark']) {
		await page.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
		await page.reload();
		await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
		await expect(restart.getByText('Held', { exact: true })).toBeVisible();
		await expectNoSeriousViolations(page);
	}
	await expectNoSidewaysScrolling(page);

	await button(page, 'New schedule').click();
	await dialog(page).getByLabel('Name').fill('Refused');
	await dialog(page).getByLabel('Runs', { exact: true }).selectOption('server.crashed');
	await dialog(page).getByLabel('It is between certain hours').click();
	await dialog(page).getByLabel('Time zone of the hours').selectOption('Europe/Berlin');
	await dialog(page).getByLabel('Out of memory').selectOption('yes');
	await dialog(page).getByLabel('Cooldown (s)').fill('30');
	await dialog(page).getByLabel('Action').selectOption('webhook');
	await dialog(page).getByLabel('Address').fill('http://plain.example.test/');
	await dialog(page).getByRole('button', { name: 'Create schedule' }).click();
	await expect(dialog(page)).toContainText('Whole seconds from 60 to 86400.');
	await expect(dialog(page)).toContainText('Enter an https address.');
	await dialog(page).getByLabel('Cooldown (s)').fill('120');
	await dialog(page).getByLabel('Address').fill('https://hooks.example.test/T0KEN');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await dialog(page).getByRole('button', { name: 'Create schedule' }).click();
	await expect(dialog(page).getByLabel('Address')).toBeFocused();
	await expect(dialog(page)).toContainText('Not that address.');

	await dialog(page).getByLabel('Name').fill('Tell me');
	await dialog(page).getByRole('button', { name: 'Create schedule' }).click();
	const signing = page.getByRole('dialog', { name: 'Signing secret' });
	await expect(signing).toContainText('whsec_c2VjcmV0');
	await signing.getByRole('button', { name: 'Done' }).click();
	await expect(dialog(page)).toHaveCount(0);
	await expect(card(page, 'Tell me')).toBeVisible();
	await expect(page.getByText('whsec_')).toHaveCount(0);
	expect(asked.findLast((one) => one.method === 'POST')!.body).toEqual({
		name: 'Tell me',
		trigger: 'server.crashed',
		cron: null,
		time_zone: null,
		conditions: [
			{ kind: 'hours', from: '22:00', to: '06:00', time_zone: 'Europe/Berlin' },
			{ kind: 'out_of_memory', is: true }
		],
		cooldown_seconds: 120,
		runs_per_hour: 3,
		enabled: true,
		tasks: [{ kind: 'webhook', value: 'https://hooks.example.test/T0KEN', delay_seconds: 0 }]
	});

	// An empty address with the task's ID keeps the one that is stored.
	await button(page, 'Edit Restart on crash').click();
	await expect(dialog(page)).toContainText('Leave empty to keep hooks.example.test …abcd');
	await dialog(page).getByRole('button', { name: 'Save changes' }).click();
	await expect(restart.getByText('Held', { exact: true })).toHaveCount(0);
	expect(asked.findLast((one) => one.method === 'PATCH')!.body).toMatchObject({
		tasks: [{ id: uuid(60), kind: 'webhook', value: '' }, { id: uuid(61) }]
	});
	// The 422 above is in the browser's own log.
	expect(problems.filter((problem) => !problem.includes('422'))).toEqual([]);
});
