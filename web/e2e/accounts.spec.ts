// The account page of each person and the users page of admins.
import type { Page } from '@playwright/test';
import { password } from './support/env';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	isPhone,
	notFoundHeading,
	openMenuButton,
	watchForProblems
} from './support/fixtures';
import { expect, Fleet, listEntry, problem, test, type Panel } from './support/panel';

const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name });
const sessionButtons = (page: Page) =>
	page.getByRole('main').getByRole('button', { name: /^Sign out/ });
const choice = (page: Page, group: string, name: string) =>
	page.getByRole('group', { name: group }).getByRole('button', { name, exact: true });
const userFilter = (page: Page) => page.getByRole('searchbox', { name: 'Filter by name or email' });

/** Makes a key of the signed-in person and returns the whole of it. */
async function makeKey(page: Page, panel: Panel, name: string): Promise<string> {
	const made = await new Fleet(page, panel).post<{ key: string }>(
		'/account/api-keys',
		{
			password,
			name,
			permissions: ['console.read'],
			server_ids: null,
			admin: false,
			allowed_ips: [],
			expires_at: null
		},
		201
	);
	return made.key;
}

test('the account page, reached from the user menu, shows how a person signs in and their keys', async ({
	page,
	fleet,
	panel
}) => {
	const user = fleet.user();
	await fleet.signIn(user);
	const name = freshName('key');
	const key = await makeKey(page, panel, name);
	await page.goto('/');

	if (isPhone(page)) await openMenuButton(page).click();
	await page.getByRole('button', { name: user }).click();
	await page.getByRole('menuitem', { name: 'Account' }).click();

	await expect(heading(page, 'Account')).toBeVisible();
	await expect(page.getByText(`Signed in as ${user}.`)).toBeVisible();
	await expect(page.getByText('Your password alone signs you in.')).toBeVisible();
	const entry = page.getByRole('listitem').filter({ hasText: name });
	await expect(entry).toContainText('All servers.');
	await expect(entry).toContainText('Never used.');
	await expect(entry).toContainText(key.slice(0, 8));
	// Only the first characters of a key are ever shown again.
	expect(await page.content()).not.toContain(key);
});

test('signing out another session on the account page ends that session and no other', async ({
	page,
	fleet,
	another
}) => {
	const user = fleet.user();
	await fleet.signIn(user);
	const elsewhere = await another(user);
	await page.goto('/account');
	await expect(page.getByText('This session.')).toHaveCount(1);
	await expect(sessionButtons(page)).toHaveCount(1);

	await sessionButtons(page).click();

	await expect(page.getByText('Session signed out')).toBeVisible();
	await expect(sessionButtons(page)).toHaveCount(0);
	expect((await elsewhere.request.get('/api/v1/auth/session')).status()).toBe(401);
	expect((await page.request.get('/api/v1/auth/session')).status()).toBe(200);
	await page.reload();
	await expect(page.getByText('This session.')).toHaveCount(1);
	await expect(sessionButtons(page)).toHaveCount(0);
});

test('the account page fits the screen and passes the accessibility check', async ({
	page,
	fleet,
	panel,
	another
}) => {
	const problems = await watchForProblems(page);
	const user = fleet.user();
	await fleet.signIn(user);
	await makeKey(
		page,
		panel,
		'a key with a name that goes on for a while to make it wrap'.slice(0, 64)
	);
	await another(user);

	await page.goto('/account');
	await expect(sessionButtons(page)).toHaveCount(1);

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(problems).toEqual([]);
});

test('the users page lists people and invites, and narrows both', async ({ page, fleet }) => {
	const server = await fleet.running();
	const person = fleet.user();
	fleet.give(server, person);
	const invited = `${freshName('new')}@example.test`;
	await fleet.post('/admin/invites', { email: invited, is_admin: false }, 201);
	await page.goto('/');
	if (isPhone(page)) await openMenuButton(page).click();
	await page.getByRole('link', { name: 'Users', exact: true }).click();
	await expect(heading(page, 'Users')).toBeVisible();

	await userFilter(page).fill(person);

	const row = listEntry(page, person);
	await expect(row).toContainText(`${person}@example.test`);
	await expect(row).toContainText('User');
	await expect(row.getByText('Off', { exact: true })).toBeVisible();
	if (isPhone(page)) await expect(row).toContainText('1 server.');
	else await expect(row.getByRole('cell', { name: '1', exact: true })).toBeVisible();

	await choice(page, 'Filter by role', 'Admins').click();
	await expect(page.getByRole('heading', { name: 'Nobody matches' })).toBeVisible();
	await choice(page, 'Filter by role', 'Users').click();
	await expect(row).toBeVisible();

	await userFilter(page).fill(invited);
	await choice(page, 'Filter by role', 'Invited').click();
	await expect(listEntry(page, invited)).toContainText('Invite sent');
	await expect(listEntry(page, invited).getByText('Invited', { exact: true })).toBeVisible();
});

test('a change of the sign-in rules is kept', async ({ page, fleet }) => {
	await page.goto('/admin/users');
	await expect(choice(page, 'Require two-factor', 'Admins')).toHaveAttribute(
		'aria-pressed',
		'true'
	);

	await choice(page, 'Invite links expire after', '7 days').click();
	await expect(page.getByText('Sign-in rules saved').first()).toBeVisible();
	await choice(page, 'Require two-factor', 'Nobody').click();
	await expect
		.poll(() => fleet.get('/admin/sign-in-rules'))
		.toEqual({ require_two_factor: 'nobody', invite_days: 7 });

	await page.reload();
	for (const [group, name] of [
		['Invite links expire after', '7 days'],
		['Require two-factor', 'Nobody']
	]) {
		await expect(choice(page, group, name)).toHaveAttribute('aria-pressed', 'true');
	}
	await choice(page, 'Require two-factor', 'Admins').click();
	await choice(page, 'Invite links expire after', '3 days').click();
	await expect
		.poll(() => fleet.get('/admin/sign-in-rules'))
		.toEqual({ require_two_factor: 'admins', invite_days: 3 });
});

test('a sign-in rule that could not be saved goes back to what it was', async ({ page, fleet }) => {
	await page.goto('/admin/users');
	await expect(choice(page, 'Invite links expire after', '3 days')).toHaveAttribute(
		'aria-pressed',
		'true'
	);
	await page.route('**/api/v1/admin/sign-in-rules', (route) =>
		route.request().method() === 'PUT' ? route.fulfill(problem(500, 'internal')) : route.continue()
	);

	await choice(page, 'Invite links expire after', '1 day').click();

	await expect(page.getByText(/Could not save the sign-in rules/)).toBeVisible();
	await expect(choice(page, 'Invite links expire after', '3 days')).toHaveAttribute(
		'aria-pressed',
		'true'
	);
	expect((await fleet.get('/admin/sign-in-rules')).invite_days).toBe(3);
});

test('the users page fits the screen and passes the accessibility check', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const person = fleet.user();
	const invited = `${freshName('a-rather-long-address-to-wrap')}@example.test`;
	await fleet.post('/admin/invites', { email: invited, is_admin: true }, 201);

	await page.goto('/admin/users');
	await expect(listEntry(page, person)).toBeVisible();

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(problems).toEqual([]);
});

test('someone who is not an admin is not told of the users page or the audit log', async ({
	page,
	fleet
}) => {
	await fleet.signIn(fleet.user());
	const asked: string[] = [];
	page.on('request', (request) => {
		if (request.url().includes('/api/v1/admin/')) asked.push(request.url());
	});

	for (const address of ['/admin/users', '/admin/audit-log']) {
		await page.goto(address);
		await expect(notFoundHeading(page)).toBeVisible();
	}
	await page.goto('/');
	await expect(heading(page, 'Servers')).toBeVisible();
	if (isPhone(page)) await openMenuButton(page).click();
	await expect(page.getByRole('link', { name: 'Servers' }).first()).toBeVisible();
	for (const name of ['Users', 'Audit log']) {
		await expect(page.getByRole('link', { name, exact: true })).toHaveCount(0);
	}
	expect(asked).toEqual([]);
});
