// Two-factor from an admin's first sign-in on: setting it up, and signing in with it.
import type { Page } from '@playwright/test';
import { createAdmin } from './support/backend';
import {
	codeField,
	expect,
	expectHome,
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	newAdmin,
	sessionCookie,
	submitCode,
	submitSignIn,
	test,
	type Admin
} from './support/fixtures';
import { continueButton, savedCodes, setUpTwoFactor } from './support/two-factor';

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
