// The audit log of the panel and the activity of one server.
import { readFileSync } from 'node:fs';
import type { Locator, Page } from '@playwright/test';
import { psql } from './support/backend';
import { adminName } from './support/env';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	isPhone,
	notFoundHeading,
	openMenuButton,
	watchForProblems
} from './support/fixtures';
import { expect, listEntry, problem, soon, commandField, test, type Panel } from './support/panel';

const panelFilter = (page: Page) =>
	page.getByRole('searchbox', { name: 'Filter by person, action or address' });
const activityFilter = (page: Page) =>
	page.getByRole('searchbox', { name: 'Filter by person or action' });
const kind = (page: Page, name: string) =>
	page.getByRole('group', { name: 'Filter by kind' }).getByRole('button', { name, exact: true });
const nothing = (page: Page) => page.getByRole('heading', { name: 'Nothing matches' });
const activity = (id: string) => `/servers/${id}/activity`;

/** Follows "Export CSV" and returns the rows of the file, the header first. */
async function exported(page: Page): Promise<string[]> {
	const download = page.waitForEvent('download');
	await page.getByRole('link', { name: 'Export CSV' }).click();
	const file = await (await download).path();
	return readFileSync(file, 'utf8').trimEnd().split(/\r?\n/);
}

/**
 * Puts entries in the log, a second apart, the first of them the oldest. The panel lists by ID,
 * which for its own entries begins with the time, so these do too.
 */
function record(panel: Panel, actor: string, count: number): void {
	psql(
		panel.databaseUrl,
		`INSERT INTO audit_log (id, created_at, category, action, actor_kind, actor_name,
			target_kind, target_name)
		SELECT overlay(replace(gen_random_uuid()::text, '-', '')
				placing lpad(to_hex((extract(epoch FROM at) * 1000)::bigint), 12, '0') from 1)::uuid,
			at, 'admin', 'node.create', 'user', '${actor}', 'node',
			'${actor}-' || lpad(n::text, 3, '0')
		FROM (SELECT n, now() - make_interval(secs => ${count} - n) AS at
			FROM generate_series(1, ${count}) AS n) AS entries`
	);
}

test('the audit log lists what was done and narrows by words and by kind', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const node = server.node.name;
	await page.goto('/');
	if (isPhone(page)) await openMenuButton(page).click();
	await page.getByRole('link', { name: 'Audit log', exact: true }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Audit log' })).toBeVisible();

	await panelFilter(page).fill(node);

	const added = listEntry(page, `Added node ${node}`);
	await expect(added).toContainText('node.create');
	await expect(listEntry(page, server.name)).toHaveCount(0);
	await kind(page, 'Sign-ins').click();
	await expect(nothing(page)).toBeVisible();
	await kind(page, 'Admin').click();
	await expect(added).toBeVisible();

	await kind(page, 'All').click();
	await panelFilter(page).fill(server.name);
	await expect(listEntry(page, `Created server ${server.name}`)).toContainText('server.create');
	await expect(added).toHaveCount(0);

	await panelFilter(page).fill('zzzz-nothing-has-this-name');
	await expect(nothing(page)).toBeVisible();
	await page.getByRole('button', { name: 'Clear filters' }).click();
	await expect(panelFilter(page)).toHaveValue('');
	await expect(listEntry(page, `Created server ${server.name}`)).toBeVisible();
});

test('the audit log turns pages newest first, and exports all that match', async ({
	page,
	fleet,
	panel
}) => {
	const actor = freshName('paging');
	record(panel, actor, 60);
	// Asking for the fleet is what signs the admin in.
	void fleet;
	const previous = page.getByRole('button', { name: 'Previous' });
	const next = page.getByRole('button', { name: 'Next' });
	await page.goto('/admin/audit-log');

	await panelFilter(page).fill(actor);

	await expect(page.getByText('Showing 50 of 60')).toBeVisible();
	await expect(listEntry(page, `${actor}-060`)).toBeVisible();
	await expect(listEntry(page, `${actor}-010`)).toHaveCount(0);
	await expect(previous).toBeDisabled();
	await next.click();
	await expect(page.getByText('Showing 51 to 60 of 60')).toBeVisible();
	await expect(listEntry(page, `${actor}-010`)).toBeVisible();
	await expect(next).toBeDisabled();
	await expect(previous).toBeFocused();

	const rows = await exported(page);
	expect(rows).toHaveLength(61);
	expect(rows.slice(1).every((row) => row.includes(actor))).toBe(true);

	await previous.click();
	await expect(page.getByText('Showing 50 of 60')).toBeVisible();
});

test('a search that the panel gives up is said so, and can be tried again', async ({
	page,
	fleet,
	panel
}) => {
	const actor = freshName('slow');
	record(panel, actor, 1);
	void fleet;
	await page.goto('/admin/audit-log');
	await expect(listEntry(page, `${actor}-001`)).toBeVisible();
	const searches = '**/api/v1/admin/audit-log?*';
	await page.route(searches, (route) => route.fulfill(problem(503, 'unavailable')));

	await panelFilter(page).fill(actor);

	const notice = page.getByRole('alert').filter({ hasText: 'Could not load the audit log' });
	await expect(notice).toContainText('This search took the panel too long.');
	await expect(panelFilter(page)).toHaveValue(actor);
	await page.unroute(searches);
	await notice.getByRole('button', { name: 'Retry' }).click();
	await expect(listEntry(page, `${actor}-001`)).toBeVisible();
});

test("a server's activity shows what was done there, as typed, and nothing from elsewhere", async ({
	page,
	fleet
}) => {
	const node = await fleet.node();
	const server = await fleet.running(node);
	const other = await fleet.running(node);
	const command = 'say <img src=x onerror=alert(1)>';
	const dialogs: string[] = [];
	page.on('dialog', (dialog) => {
		dialogs.push(dialog.message());
		void dialog.dismiss();
	});
	await page.goto(`/servers/${server.id}`);
	await commandField(page).fill(command);
	await commandField(page).press('Enter');
	await expect
		.poll(async () => JSON.stringify(await fleet.get(`${activity(server.id)}?category=console`)))
		.toContain('console.command');
	await fleet.power(server, 'kill');
	await fleet.power(other, 'restart');

	await page.getByRole('link', { name: 'Activity' }).filter({ visible: true }).first().click();

	await expect(listEntry(page, 'Ran a command')).toContainText(command);
	await expect(listEntry(page, 'Killed the server')).toBeVisible();
	await expect(listEntry(page, 'Restarted the server')).toHaveCount(0);
	await expect(page.getByRole('main').getByText(other.name)).toHaveCount(0);
	await expect(page.locator('img[src="x"]')).toHaveCount(0);
	expect(dialogs).toEqual([]);

	await kind(page, 'Power').click();
	await expect(listEntry(page, 'Ran a command')).toHaveCount(0);
	await expect(listEntry(page, 'Killed the server')).toBeVisible();
	await kind(page, 'Console').click();
	await expect(listEntry(page, 'Killed the server')).toHaveCount(0);
	const rows = await exported(page);
	expect(rows).toHaveLength(2);
	expect(rows[1]).toContain('console.command');

	await kind(page, 'All').click();
	await activityFilter(page).fill('power.kill');
	await expect(listEntry(page, 'Killed the server')).toBeVisible();
	await expect(listEntry(page, 'Ran a command')).toHaveCount(0);
});

test("a member with activity.read sees the activity without anyone's address", async ({
	page,
	fleet,
	another,
	extraHTTPHeaders
}) => {
	const address = extraHTTPHeaders?.['x-forwarded-for'] ?? '';
	const server = await fleet.running();
	const member = fleet.user();
	await fleet.share(server, member, ['activity.read']);
	await fleet.power(server, 'kill');
	await page.goto(activity(server.id));
	await expect(listEntry(page, 'Killed the server')).toContainText(address);

	const theirs = await another(member);
	await theirs.goto(activity(server.id));

	await expect(listEntry(theirs, 'Killed the server')).toBeVisible(soon);
	await expect(theirs.getByRole('main').getByText(address)).toHaveCount(0);
});

test('a member without activity.read has no activity page', async ({ fleet, another }) => {
	const server = await fleet.running();
	const member = fleet.user();
	await fleet.share(server, member, ['console.read']);
	const page = await another(member);

	await page.goto(`/servers/${server.id}`);
	await expect(page.getByRole('heading', { level: 1, name: server.name })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Activity' })).toHaveCount(0);
	await page.goto(activity(server.id));

	await expect(notFoundHeading(page)).toBeVisible();
});

test('the audit log and the activity fit the screen and pass the accessibility check', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const server = await fleet.running();
	await fleet.power(server, 'kill');

	for (const [address, entry] of [
		['/admin/audit-log', server.name],
		[activity(server.id), 'Killed the server']
	]) {
		await page.goto(address);
		await expect(listEntry(page, entry).first()).toBeVisible();
		await expectNoSidewaysScrolling(page);
		await expectNoSeriousViolations(page);
	}
	expect(problems).toEqual([]);
});

/** What an open entry says under one heading. */
const fact = (within: Locator, name: string) => within.locator(`dt:text-is("${name}") + dd`);

async function openEntry(page: Page, title: string): Promise<Locator> {
	await page.getByRole('button', { name: `Details of: ${title}`, exact: true }).click();
	const entry = page.getByRole('dialog', { name: title });
	await expect(entry).toBeVisible();
	return entry;
}

test('an entry of the audit log opens with all that is known of it', async ({
	page,
	fleet,
	extraHTTPHeaders
}) => {
	const { name } = await fleet.node();
	await page.goto('/admin/audit-log');
	await panelFilter(page).fill(name);

	const entry = await openEntry(page, `Added node ${name}`);

	await expect(entry).toContainText('node.create. An entry cannot be edited or deleted.');
	await expect(fact(entry, 'Who')).toHaveText(adminName);
	await expect(fact(entry, 'Node')).toHaveText(name);
	await expect(fact(entry, 'From')).toHaveText(extraHTTPHeaders?.['x-forwarded-for'] ?? '');
	await expect(fact(entry, 'When')).toHaveText(/\d{4}.*\d\d:\d\d:\d\d/);
	await expect(fact(entry, 'Entry')).toHaveText(/^[0-9a-f-]{36}$/);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await entry.getByRole('button', { name: 'Close' }).first().click();
	await expect(entry).toHaveCount(0);
});

test("an entry of a server's activity opens, without the address for a member", async ({
	page,
	fleet,
	another,
	extraHTTPHeaders
}) => {
	const server = await fleet.running();
	const member = fleet.user();
	await fleet.share(server, member, ['console.read', 'activity.read']);
	const title = `Added ${member} to ${server.name}`;
	const theirs = await another(member);

	for (const [viewer, from] of [
		[page, extraHTTPHeaders?.['x-forwarded-for'] ?? ''],
		[theirs, 'Not shown to you']
	] as const) {
		await viewer.goto(activity(server.id));
		const entry = await openEntry(viewer, title);
		await expect(entry).toContainText('member.add.');
		await expect(fact(entry, 'Who')).toHaveText(adminName);
		await expect(fact(entry, 'User')).toHaveText(member);
		await expect(fact(entry, 'Added')).toContainText('See live output');
		await expect(fact(entry, 'Added')).toContainText('See the activity');
		await expect(fact(entry, 'From')).toHaveText(from);
	}
});
