// Invite and password reset links, as the person who was sent one meets them.
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import { adminName, password } from './support/env';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	submitSignIn
} from './support/fixtures';
import { expect, test, type Fleet, type Panel } from './support/panel';

const newPassword = 'another-long-passphrase-7';
const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name });
/** The token is in the address only until the page has read it. */
const tokenGone = (page: Page, path: string) =>
	expect(page).toHaveURL((url) => url.pathname === path && url.hash === '');
const signedInAs = async (page: Page) => {
	const reply = await page.request.get('/api/v1/auth/session');
	return reply.status() === 200 ? (await reply.json()).user.username : reply.status();
};

async function invite(fleet: Fleet, email: string): Promise<string> {
	const made = await fleet.post('/admin/invites', { email, is_admin: false }, 201);
	return made.link.url;
}

async function choose(page: Page, username: string): Promise<void> {
	await page.getByLabel('Username', { exact: true }).fill(username);
	await page.getByLabel('Password', { exact: true }).fill(password);
	await page.getByLabel('Password again').fill(password);
	await page.getByRole('button', { name: 'Create account' }).click();
}

function userId(panel: Panel, username: string): string {
	return psql(panel.databaseUrl, `SELECT id FROM users WHERE username = '${username}'`);
}

test('an invite link leads to a signed-in account, and works once', async ({ page, fleet }) => {
	const name = freshName('invited');
	const email = `${name}@example.test`;
	const link = await invite(fleet, email);
	await page.context().clearCookies();

	await page.goto(link);

	await expect(heading(page, 'Join Kurogane')).toBeVisible();
	await expect(page.getByText(`You were invited as ${email}.`)).toBeVisible();
	await tokenGone(page, '/invite');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await choose(page, name);
	await expect(heading(page, 'Servers')).toBeVisible();
	expect(await signedInAs(page)).toBe(name);

	await page.context().clearCookies();
	await page.goto(link);
	await expect(heading(page, 'This invite does not work')).toBeVisible();
});

test('a link that was never made is said not to work', async ({ page }) => {
	for (const [path, title] of [
		['/invite', 'This invite does not work'],
		['/reset-password', 'This link does not work']
	]) {
		await page.goto(`${path}#${'x'.repeat(43)}`);
		await expect(heading(page, title)).toBeVisible();
		await expect(page.getByRole('link', { name: 'Go to sign in' })).toBeVisible();
		await expectNoSidewaysScrolling(page);
		await expectNoSeriousViolations(page);
	}
});

test('an invite for an address that has an account by now makes none', async ({
	page,
	fleet,
	panel
}) => {
	const name = freshName('quicker');
	const email = `${name}@example.test`;
	const link = await invite(fleet, email);
	psql(
		panel.databaseUrl,
		`INSERT INTO users (id, username, email, password_hash, is_admin)
		SELECT gen_random_uuid(), '${name}', '${email}', password_hash, false
		FROM users WHERE username = '${adminName}'`
	);
	await page.context().clearCookies();
	await page.goto(link);

	await choose(page, freshName('second'));

	await expect(heading(page, 'You already have an account')).toBeVisible();
	expect(await signedInAs(page)).toBe(401);
	const accounts = `SELECT count(*) FROM users WHERE lower(email) = '${email}'`;
	expect(psql(panel.databaseUrl, accounts)).toBe('1');
});

test('a reset link sets a new password, ends the sessions and works once', async ({
	page,
	fleet,
	panel,
	another
}) => {
	const user = fleet.user();
	const elsewhere = await another(user);
	const made = await fleet.post(`/admin/users/${userId(panel, user)}/password-reset`, {}, 201);
	await page.context().clearCookies();

	await page.goto(made.url);

	await expect(heading(page, 'Choose a new password')).toBeVisible();
	await expect(page.getByText(`For the account ${user}.`)).toBeVisible();
	await tokenGone(page, '/reset-password');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await page.getByLabel('New password', { exact: true }).fill(newPassword);
	await page.getByLabel('New password again').fill(newPassword);
	await page.getByRole('button', { name: 'Change password' }).click();
	await expect(heading(page, 'Password changed')).toBeVisible();
	expect(await signedInAs(elsewhere)).toBe(401);

	await page.getByRole('link', { name: 'Go to sign in' }).click();
	await submitSignIn(page, user, password);
	await expect(page.getByText('Wrong username, email or password.')).toBeVisible();
	await submitSignIn(page, user, newPassword);
	await expect(heading(page, 'Servers')).toBeVisible();

	await page.context().clearCookies();
	await page.goto(made.url);
	await expect(heading(page, 'This link does not work')).toBeVisible();
});
