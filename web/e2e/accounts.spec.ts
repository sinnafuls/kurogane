// The account page of each person and the users page of admins.
import type { APIRequestContext, Locator, Page } from '@playwright/test';
import { psql } from './support/backend';
import { adminName, password } from './support/env';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	isPhone,
	notFoundHeading,
	openMenuButton,
	sessionCookieName,
	watchForProblems
} from './support/fixtures';
import { expect, Fleet, listEntry, problem, test, type Panel } from './support/panel';
import { continueButton, enrol, savedCodes, setUpTwoFactor } from './support/two-factor';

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

const newPassword = 'another-long-passphrase-7';
const dialog = (page: Page, name?: string) => page.getByRole('dialog', { name });
const press = (within: Locator, name: string) =>
	within.getByRole('button', { name, exact: true }).click();
/** What a field that is shown once holds, found by the button that copies it. */
const copied = (within: Locator, name: string) =>
	within.getByRole('button', { name }).locator('..').locator('code').innerText();

function userId(panel: Panel, username: string): string {
	return psql(panel.databaseUrl, `SELECT id FROM users WHERE username = '${username}'`);
}

/** Whether the panel still takes a session or a key, asked without a browser. */
async function answers(
	request: APIRequestContext,
	credential: { session: string } | { key: string }
) {
	const headers: Record<string, string> =
		'key' in credential
			? { authorization: `Bearer ${credential.key}` }
			: { cookie: `${sessionCookieName}=${credential.session}` };
	const path = 'key' in credential ? '/api/v1/servers' : '/api/v1/auth/session';
	return (await request.get(path, { headers })).status();
}

async function sessionOf(page: Page): Promise<string> {
	const cookies = await page.context().cookies();
	return cookies.find((cookie) => cookie.name === sessionCookieName)?.value ?? '';
}

/** Opens what an admin can do with one person. */
async function manage(page: Page, name: string): Promise<Locator> {
	await page.goto('/admin/users');
	await userFilter(page).fill(name);
	await page.getByRole('button', { name: `Manage ${name}`, exact: true }).click();
	await expect(dialog(page, `Manage ${name}`)).toBeVisible();
	return dialog(page);
}

test('a password change needs the current one, and signs out the other sessions', async ({
	page,
	fleet,
	panel,
	another,
	request
}) => {
	const user = fleet.user();
	await fleet.signIn(user);
	const elsewhere = await sessionOf(await another(user));
	const key = await makeKey(page, panel, freshName('key'));
	await page.goto('/account');
	await page.getByRole('button', { name: 'Change password' }).click();
	const form = dialog(page, 'Change password');
	await form.getByLabel('Current password').fill('not-the-password-at-all');
	await form.getByLabel('New password', { exact: true }).fill(newPassword);
	await form.getByLabel('New password again').fill(newPassword);

	await press(form, 'Change password');
	await expect(form.getByText('That password is not right.')).toBeVisible();
	await form.getByLabel('Current password').fill(password);
	await press(form, 'Change password');

	await expect(page.getByText('Password changed. Your other sessions')).toBeVisible();
	await expect(form).toHaveCount(0);
	expect(await answers(request, { session: elsewhere })).toBe(401);
	expect(await answers(request, { session: await sessionOf(page) })).toBe(200);
	expect(await answers(request, { key })).toBe(200);
	for (const [secret, status] of [
		[password, 401],
		[newPassword, 200]
	] as const) {
		const reply = await request.post('/api/v1/auth/login', {
			headers: { origin: panel.url },
			data: { login: user, password: secret }
		});
		expect(reply.status()).toBe(status);
	}
});

test('a key made on the account page is shown once, works, and stops when revoked', async ({
	page,
	fleet,
	request
}) => {
	await fleet.signIn(fleet.user());
	const name = freshName('script');
	await page.goto('/account');
	await page.getByRole('button', { name: 'New API key' }).click();
	const form = dialog(page, 'New API key');
	await form.getByLabel('Name', { exact: true }).fill(name);
	await form.getByRole('checkbox', { name: /^See live output/ }).check();
	await form.getByLabel('Your password').fill(password);

	await press(form, 'Create key');

	const made = dialog(page, 'Copy your key');
	const key = await copied(made, 'Copy api key');
	expect(key).toMatch(/^kg_[A-Za-z0-9_-]{43}$/);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(await answers(request, { key })).toBe(200);
	await press(made, 'Done');
	const entry = page.getByRole('listitem').filter({ hasText: name });
	await expect(entry).toBeVisible();
	expect(await page.content()).not.toContain(key);
	await page.reload();
	await expect(entry).toBeVisible();
	expect(await page.content()).not.toContain(key);

	await entry.getByRole('button', { name: `Revoke ${name}` }).click();
	await press(page.getByRole('alertdialog', { name: `Revoke ${name}?` }), 'Revoke key');

	await expect(page.getByText('Key revoked')).toBeVisible();
	await expect(entry).toHaveCount(0);
	expect(await answers(request, { key })).toBe(401);
});

test('an invite gets a new link, which voids the first, and can be withdrawn', async ({
	page,
	fleet,
	browser
}) => {
	// Asking for the fleet is what signs the admin in.
	void fleet;
	const email = `${freshName('guest')}@example.test`;
	const context = await browser.newContext();
	const visitor = await context.newPage();
	const opens = async (link: string, title: string) => {
		await visitor.goto('about:blank');
		await visitor.goto(link);
		await expect(visitor.getByRole('heading', { level: 1, name: title })).toBeVisible();
	};
	const invited = async () => {
		await userFilter(page).fill(email);
		await page.getByRole('button', { name: `Manage ${email}` }).click();
	};
	await page.goto('/admin/users');
	await page.getByRole('button', { name: 'Invite user' }).first().click();
	await dialog(page, 'Invite user').getByLabel('Email').fill(email);
	await press(dialog(page), 'Create invite link');
	const first = await copied(dialog(page, 'Copy the invite link'), 'Copy link');
	await press(dialog(page), 'Done');
	await opens(first, 'Join Kurogane');

	await invited();
	await press(dialog(page, `Invite for ${email}`), 'New link');
	await press(dialog(page), 'Make new link');
	const second = await copied(dialog(page, 'Copy the invite link'), 'Copy link');
	await press(dialog(page), 'Done');

	expect(second).not.toBe(first);
	await opens(first, 'This invite does not work');
	await opens(second, 'Join Kurogane');

	await invited();
	await press(dialog(page, `Invite for ${email}`), 'Withdraw');
	await press(dialog(page), 'Withdraw invite');

	await expect(page.getByRole('button', { name: `Manage ${email}` })).toHaveCount(0);
	await opens(second, 'This invite does not work');
	await context.close();
});

test("an admin changes someone's role, and makes a reset link for them", async ({
	page,
	fleet,
	browser
}) => {
	const user = fleet.user();
	const isAdmin = async () =>
		(await fleet.get('/admin/users?limit=100')).items.find(
			(entry: any) => entry.user.username === user
		).user.is_admin;
	const menu = await manage(page, user);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await press(menu, 'Make admin');
	await expect(dialog(page, `Make ${user} an admin?`)).toBeVisible();
	await press(menu, 'Make admin');
	await expect(page.getByText(`${user} is now an admin`)).toBeVisible();
	expect(await isAdmin()).toBe(true);
	await press(menu, 'Make user');
	await press(menu, 'Make user');
	await expect(page.getByText(`${user} is now a user`)).toBeVisible();
	expect(await isAdmin()).toBe(false);

	await press(menu, 'Reset link');
	await press(menu, 'Make link');
	const link = await copied(dialog(page, `Copy the reset link for ${user}`), 'Copy link');
	const context = await browser.newContext();
	const visitor = await context.newPage();
	await visitor.goto(link);
	await expect(visitor.getByText(`For the account ${user}.`)).toBeVisible();
	await context.close();
});

test("an admin removes someone's two-factor, signs them out everywhere and deletes them", async ({
	page,
	fleet,
	panel,
	another,
	request
}) => {
	const user = fleet.user();
	const { session } = await enrol(panel.url, user);
	const menu = await manage(page, user);

	await press(menu, 'Remove');
	await press(dialog(page, `Remove two-factor from ${user}?`), 'Remove two-factor');
	await expect(page.getByText(`Two-factor removed from ${user}`)).toBeVisible();
	await expect(menu.getByRole('button', { name: 'Remove', exact: true })).toBeDisabled();
	expect(await answers(request, { session })).toBe(401);

	const theirs = await another(user);
	const open = await sessionOf(theirs);
	const key = await makeKey(theirs, panel, freshName('key'));
	await press(menu, 'Sign out');
	await press(dialog(page, `Sign ${user} out everywhere?`), 'Sign out everywhere');
	await expect(page.getByText(`${user} signed out everywhere.`)).toBeVisible();
	expect(await answers(request, { session: open })).toBe(401);
	expect(await answers(request, { key })).toBe(401);

	await press(menu, 'Delete');
	await press(dialog(page, `Delete ${user}?`), 'Delete user');
	await expect(page.getByText(`${user} deleted`)).toBeVisible();
	await expect(page.getByRole('button', { name: `Manage ${user}` })).toHaveCount(0);
	expect(userId(panel, user)).toBe('');
});

test('the only admin cannot be made a user or deleted, nor can an owner of servers be deleted', async ({
	page,
	fleet,
	panel
}) => {
	const server = await fleet.create(await fleet.node());
	const owner = fleet.user();
	fleet.give(server, owner);
	// Other tests of this worker may have left admins behind.
	psql(panel.databaseUrl, `UPDATE users SET is_admin = false WHERE username <> '${adminName}'`);

	const theirs = await manage(page, owner);
	await expect(theirs.getByRole('button', { name: 'Delete', exact: true })).toBeDisabled();
	await expect(
		theirs.getByText('Owns 1 server. A server has to be deleted before its owner can be.')
	).toBeVisible();

	const own = await manage(page, adminName);
	await expect(own.getByRole('button', { name: 'Make user', exact: true })).toBeDisabled();
	await expect(own.getByRole('button', { name: 'Delete', exact: true })).toBeDisabled();
	await expect(
		own.getByText('This is the only admin. Make someone else an admin first.').first()
	).toBeVisible();
});

test('someone made an admin is taken to set up two-factor, and back to where they were', async ({
	page,
	fleet,
	panel,
	another
}) => {
	const server = await fleet.running();
	const user = fleet.user();
	fleet.give(server, user);
	const theirs = await another(user);
	await theirs.goto(`/servers/${server.id}`);
	const title = theirs.getByRole('heading', { level: 1, name: server.name });
	await expect(title).toBeVisible();

	const reply = await page.request.patch(`${panel.url}/api/v1/admin/users/${userId(panel, user)}`, {
		headers: { origin: panel.url },
		data: { is_admin: true }
	});
	expect(reply.status(), await reply.text()).toBe(200);

	// The open page asks the panel again by itself, and is told.
	await expect(theirs).toHaveURL((url) => url.pathname === '/two-factor', { timeout: 15_000 });
	await setUpTwoFactor(theirs);
	await savedCodes(theirs).check();
	await continueButton(theirs).click();

	await expect(theirs).toHaveURL((url) => url.pathname === `/servers/${server.id}`);
	await expect(title).toBeVisible();
	await theirs.goto('/admin/users');
	await expect(heading(theirs, 'Users')).toBeVisible();
});
