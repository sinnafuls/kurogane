import { randomBytes, randomInt } from 'node:crypto';
import AxeBuilder from '@axe-core/playwright';
import { expect, test as base, type Locator, type Page } from '@playwright/test';
import { createAdmin } from './backend';
import { adminName, panelUrl, password, sessionCookieName } from './env';
import { enrol, useSession, type Enrolment } from './two-factor';

export { expect, sessionCookieName };

export const test = base.extend({
	// Every test is its own client, so no test can use up another's rate limit.
	extraHTTPHeaders: async ({}, use) => {
		const address = `10.${randomInt(256)}.${randomInt(256)}.${randomInt(1, 255)}`;
		await use({ 'x-forwarded-for': address });
	}
});

/** A sign-in name no other test uses. */
export const freshName = (prefix: string) => `${prefix}-${randomBytes(5).toString('hex')}`;

export const signInHeading = (page: Page) =>
	page.getByRole('heading', { level: 1, name: 'Sign in to Kurogane' });
export const notFoundHeading = (page: Page) =>
	page.getByRole('heading', { level: 1, name: 'Page not found' });
export const loginField = (page: Page) => page.getByLabel('Username or email');
export const passwordField = (page: Page) => page.getByLabel('Password', { exact: true });
export const signInButton = (page: Page) =>
	page.getByRole('button', { name: 'Sign in', exact: true });
export const userButton = (page: Page, name = adminName) => page.getByRole('button', { name });
export const openMenuButton = (page: Page) => page.getByRole('button', { name: 'Open menu' });
export const signOutItem = (page: Page) => page.getByRole('menuitem', { name: 'Sign out' });

export const isPhone = (page: Page) => (page.viewportSize()?.width ?? 0) < 768;

export async function submitSignIn(page: Page, login: string, secret = password): Promise<void> {
	await loginField(page).fill(login);
	await passwordField(page).fill(secret);
	await signInButton(page).click();
}

/** Submits the form and returns the status the panel answered with. */
export async function answerTo(page: Page, submit: () => Promise<void>): Promise<number> {
	const response = page.waitForResponse((reply) => reply.url().endsWith('/api/v1/auth/login'));
	await submit();
	return (await response).status();
}

/**
 * Signs the shared panel's admin in without the form, for tests that are about something else.
 * The session is shared by them all, so none of them may end it.
 */
export async function signInByApi(page: Page): Promise<void> {
	const session = process.env.KUROGANE_E2E_ADMIN_SESSION;
	if (!session) throw new Error('the global setup did not run');
	await useSession(page, session);
}

export interface Admin extends Enrolment {
	name: string;
}

/** An admin of a test's own with two-factor on, for a test that signs in or out. */
export async function newAdmin(prefix = 'admin'): Promise<Admin> {
	const name = freshName(prefix);
	createAdmin(name);
	return { name, ...(await enrol(panelUrl, name)) };
}

export const codeField = (page: Page) => page.getByLabel('Code', { exact: true });

/** Gives the code that the form asks for after the password. */
export async function submitCode(page: Page, code: string): Promise<void> {
	await codeField(page).fill(code);
	await signInButton(page).click();
}

export async function signInThroughForm(page: Page, admin: Admin): Promise<void> {
	await submitSignIn(page, admin.name);
	await submitCode(page, await admin.app.code());
}

export async function sessionCookie(page: Page) {
	const cookies = await page.context().cookies();
	return cookies.find((cookie) => cookie.name === sessionCookieName);
}

export async function expectHome(page: Page): Promise<void> {
	await expect(page).toHaveURL((url) => url.pathname === '/');
	await expect(page.getByRole('heading', { level: 1, name: 'Servers' })).toBeVisible();
	await expect(page.getByText('No servers yet')).toBeVisible();
}

export async function expectNothingPrivate(page: Page, name = adminName): Promise<void> {
	await expect(page.getByRole('heading', { name: 'Servers' })).toHaveCount(0);
	await expect(page.getByText('No servers yet')).toHaveCount(0);
	await expect(page.getByText(name)).toHaveCount(0);
}

/** On a phone the sidebar, and the user button in it, is behind "Open menu". */
export async function openUserMenu(page: Page, name = adminName): Promise<void> {
	if (isPhone(page)) await openMenuButton(page).click();
	await userButton(page, name).click();
	await expect(signOutItem(page)).toBeVisible();
}

export async function finishAnimations(page: Page): Promise<void> {
	await page.evaluate(async () => {
		await document.fonts.ready;
		const ending = document
			.getAnimations()
			.filter((animation) => animation.effect?.getComputedTiming().iterations !== Infinity);
		await Promise.all(ending.map((animation) => animation.finished.catch(() => undefined)));
	});
}

export async function settle(page: Page): Promise<void> {
	await page.waitForLoadState('networkidle');
	await finishAnimations(page);
}

export async function tabTo(page: Page, target: Locator): Promise<void> {
	await expect(target).toBeVisible();
	for (let presses = 0; presses < 30; presses++) {
		if (await target.evaluate((element) => element === document.activeElement)) return;
		await page.keyboard.press('Tab');
	}
	await expect(target, 'not reachable with Tab').toBeFocused();
}

/**
 * Collects script errors, console errors and content security policy violations. Call it
 * before the first navigation. `expected` lists API answers that are errors by design; the
 * browser logs each as a failed resource.
 */
export async function watchForProblems(
	page: Page,
	expected: [path: string, status: number][] = [['/api/v1/auth/session', 401]]
): Promise<string[]> {
	const problems: string[] = [];
	await page.exposeFunction('reportViolation', (violation: string) => problems.push(violation));
	await page.addInitScript(() => {
		document.addEventListener('securitypolicyviolation', (event) => {
			const report = (window as unknown as { reportViolation: (text: string) => void })
				.reportViolation;
			report(`CSP ${event.effectiveDirective} blocked ${event.blockedURI}`);
		});
	});
	page.on('pageerror', (error) => problems.push(`uncaught: ${error.message}`));
	page.on('console', (message) => {
		if (message.type() !== 'error') return;
		const { url } = message.location();
		const byDesign = expected.some(
			([path, status]) =>
				url.endsWith(path) &&
				message.text().startsWith('Failed to load resource') &&
				message.text().includes(`status of ${status} `)
		);
		if (!byDesign) problems.push(`console: ${message.text()} ${url}`);
	});
	return problems;
}

export async function expectNoSeriousViolations(page: Page, ready = settle): Promise<void> {
	await ready(page);
	const { violations } = await new AxeBuilder({ page }).analyze();
	const serious = violations
		.filter((violation) => violation.impact === 'serious' || violation.impact === 'critical')
		.map((violation) => ({
			rule: violation.id,
			help: violation.help,
			elements: violation.nodes.map((node) => node.target.join(' '))
		}));
	expect(serious).toEqual([]);
}

/** Neither the document nor its main region is wider than it looks. */
export async function expectNoSidewaysScrolling(page: Page, ready = settle): Promise<void> {
	await ready(page);
	const viewport = page.viewportSize()?.width ?? 0;
	const widths = await page.evaluate(() => ({
		document: Math.max(document.documentElement.scrollWidth, window.innerWidth),
		overflowing: [...document.querySelectorAll('main')]
			.filter((main) => main.scrollWidth > main.clientWidth + 1)
			.map((main) => `main is ${main.scrollWidth} px in ${main.clientWidth} px`)
	}));
	expect(widths.document).toBeLessThanOrEqual(viewport);
	expect(widths.overflowing).toEqual([]);
}
