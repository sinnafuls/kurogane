// Two-factor from an admin's first sign-in on: setting it up, and signing in with it.
import type { APIRequestContext, Page } from '@playwright/test';
import { createAdmin, psql } from './support/backend';
import { panelUrl, password } from './support/env';
import {
	codeField,
	expect,
	expectHome,
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	newAdmin,
	sessionCookie,
	sessionCookieName,
	submitCode,
	submitSignIn,
	test,
	type Admin
} from './support/fixtures';
import { Authenticator, continueButton, savedCodes, setUpTwoFactor } from './support/two-factor';

const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name });
const atSetup = (page: Page) => expect(page).toHaveURL((url) => url.pathname === '/two-factor');
const refusedCode = (page: Page) =>
	page.getByText('That code is not right, or it was used already.');

/** The first step of a sign-in, up to where the code is asked for. */
async function givePassword(page: Page, admin: Admin): Promise<void> {
	await page.goto('/sign-in');
	await submitSignIn(page, admin.name);
	await expect(heading(page, 'Enter your code')).toBeVisible();
}

async function useRecoveryCode(page: Page, code: string): Promise<void> {
	await page.getByLabel('Recovery code', { exact: true }).fill(code);
	await page.getByRole('button', { name: 'Sign in', exact: true }).click();
}

test('the first sign-in of an admin goes through setup, and goes on once the codes are saved', async ({
	page
}) => {
	const name = freshName('first');
	createAdmin(name);
	await page.goto('/sign-in');
	await submitSignIn(page, name);
	await atSetup(page);
	// Every other page leads back here.
	await page.goto('/');
	await atSetup(page);
	await expect(page.getByText(`Signed in as ${name}.`)).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	const { codes } = await setUpTwoFactor(page);

	expect(new Set(codes).size).toBe(10);
	await expect(continueButton(page)).toBeDisabled();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await savedCodes(page).check();
	await continueButton(page).click();
	await expectHome(page);
	await page.reload();
	await expectHome(page);
});

test('a sign-in asks for a code, and takes neither a wrong one nor one used before', async ({
	page
}) => {
	const admin = await newAdmin();
	await givePassword(page, admin);
	await expect(codeField(page)).toBeFocused();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await submitCode(page, admin.app.wrongCode());
	await expect(refusedCode(page)).toBeVisible();
	expect(await sessionCookie(page)).toBeUndefined();

	await submitCode(page, await admin.app.code());
	await expectHome(page);

	await page.context().clearCookies();
	await givePassword(page, admin);
	await submitCode(page, admin.app.used);
	await expect(refusedCode(page)).toBeVisible();
	expect(await sessionCookie(page)).toBeUndefined();
	await submitCode(page, await admin.app.code());
	await expectHome(page);
});

test('a recovery code signs in once', async ({ page }) => {
	const admin = await newAdmin();
	const [first = '', second = ''] = admin.recoveryCodes;
	await givePassword(page, admin);
	await page.getByRole('button', { name: 'Use a recovery code instead' }).click();
	await expect(heading(page, 'Enter a recovery code')).toBeVisible();

	await useRecoveryCode(page, first);
	await expectHome(page);

	await page.context().clearCookies();
	await givePassword(page, admin);
	await page.getByRole('button', { name: 'Use a recovery code instead' }).click();
	await useRecoveryCode(page, first);
	await expect(refusedCode(page)).toBeVisible();
	expect(await sessionCookie(page)).toBeUndefined();
	await useRecoveryCode(page, second);
	await expectHome(page);

	await page.goto('/account');
	await expect(page.getByText('8 recovery codes left.')).toBeVisible();
});

/** A new admin, signed in with a password and so asked to set two-factor up. */
async function askedToSetUp(page: Page): Promise<string> {
	const name = freshName('demoted');
	createAdmin(name);
	await page.goto('/sign-in?next=%2Faccount');
	await submitSignIn(page, name);
	await expect(heading(page, 'Set up two-factor')).toBeVisible();
	return name;
}

/** Makes an admin a plain user, as another admin would. */
async function demote(request: APIRequestContext, name: string): Promise<void> {
	const database = process.env.KUROGANE_E2E_DATABASE_URL as string;
	const id = psql(database, `SELECT id FROM users WHERE username = '${name}'`);
	const session = process.env.KUROGANE_E2E_ADMIN_SESSION;
	const reply = await request.patch(`${panelUrl}/api/v1/admin/users/${id}`, {
		headers: { origin: panelUrl, cookie: `${sessionCookieName}=${session}` },
		data: { is_admin: false }
	});
	expect(reply.status(), await reply.text()).toBe(200);
}

async function pressContinue(page: Page): Promise<void> {
	await page.getByLabel('Password', { exact: true }).fill(password);
	await page.getByRole('button', { name: 'Continue', exact: true }).click();
}

const comeBack = (page: Page) => page.evaluate(() => void window.dispatchEvent(new Event('focus')));
const showAgain = (page: Page) =>
	page.evaluate(() => void document.dispatchEvent(new Event('visibilitychange')));

for (const [what, does] of [
	['press Continue', pressContinue],
	['come back to the window', comeBack],
	['show the tab again', showAgain]
] as const) {
	test(`someone made a user again during setup goes on when they ${what}`, async ({
		page,
		request
	}) => {
		const name = await askedToSetUp(page);
		await demote(request, name);

		await does(page);

		await expect(page).toHaveURL((url) => url.pathname === '/account');
		await expect(page.getByText('Your password alone signs you in.')).toBeVisible();
	});
}

test('a setup that shows its key is finished, also by someone made a user meanwhile', async ({
	page,
	request
}) => {
	const name = await askedToSetUp(page);
	await pressContinue(page);
	const key = page.getByRole('button', { name: 'Copy key' }).locator('..').locator('code');
	const app = new Authenticator(await key.innerText());
	await demote(request, name);

	await comeBack(page);
	await page.getByLabel('Code from the app').fill(await app.code());
	await page.getByRole('button', { name: 'Turn on two-factor' }).click();

	await expect(heading(page, 'Save your recovery codes')).toBeVisible();
	await comeBack(page);
	await savedCodes(page).check();
	await continueButton(page).click();
	await expect(page).toHaveURL((url) => url.pathname === '/account');
});
