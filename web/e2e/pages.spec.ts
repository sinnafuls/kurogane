import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { APIResponse } from '@playwright/test';
import { devPages } from './support/env';
import {
	answerTo,
	expect,
	expectHome,
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	newAdmin,
	notFoundHeading,
	openUserMenu,
	signInButton,
	signInByApi,
	signInHeading,
	signInThroughForm,
	signOutItem,
	submitSignIn,
	test,
	watchForProblems
} from './support/fixtures';

test('an unknown address shows the not-found page', async ({ page }) => {
	await page.goto('/no/such/page');

	await expect(notFoundHeading(page)).toBeVisible();
});

for (const address of devPages) {
	test(`${address} is not found in the production build`, async ({ page }) => {
		await page.goto(address);
		await expect(notFoundHeading(page)).toBeVisible();

		await signInByApi(page);
		await page.goto(address);
		await expect(notFoundHeading(page)).toBeVisible();
	});
}

test('the built files contain no preview sample data', () => {
	const build = fileURLToPath(new URL('../build/', import.meta.url));
	const files = readdirSync(build, { recursive: true, withFileTypes: true })
		.filter((entry) => entry.isFile())
		.map((entry) => `${entry.parentPath}/${entry.name}`);
	expect(files.some((file) => file.endsWith('.js'))).toBe(true);

	const leaks = files.flatMap((file) => {
		const content = `${file}\n${readFileSync(file, 'utf8')}`;
		return ['survival-smp', '203.0.113', 'ironfox']
			.filter((sample) => content.includes(sample))
			.map((sample) => `${sample} in ${file}`);
	});

	expect(leaks).toEqual([]);
});

test('the panel serves the licences of what it bundles', async ({ request }) => {
	const response = await request.get('/licenses.txt');
	expect(response.status()).toBe(200);
	expect(response.headers()['content-type']).toBe('text/plain; charset=utf-8');
	const text = await response.text();
	for (const name of ['@fontsource-variable/geist', '@fontsource-variable/geist-mono']) {
		expect(text).toMatch(new RegExp(`^${name} [\\d.]+ \\(OFL-1.1\\)$`, 'm'));
	}
	expect(text).toContain('SIL OPEN FONT LICENSE');
	for (const name of ['svelte', 'bits-ui', 'three', 'tailwindcss']) {
		expect(text).toMatch(new RegExp(`^${name} [\\d.]+ \\(`, 'm'));
	}
});

function expectSecurityHeaders(response: APIResponse) {
	const headers = response.headers();
	expect(headers['x-content-type-options'], response.url()).toBe('nosniff');
	expect(headers['referrer-policy'], response.url()).toBe('same-origin');
	const policy = headers['content-security-policy'] ?? '';
	for (const directive of [
		"default-src 'self'",
		"object-src 'none'",
		"base-uri 'self'",
		"form-action 'self'",
		"frame-ancestors 'none'"
	]) {
		expect(policy.split(';').map((part) => part.trim())).toContain(directive);
	}
	const scripts = policy.split(';').find((part) => part.trim().startsWith('script-src')) ?? '';
	expect(scripts).not.toMatch(/'unsafe-inline'|'unsafe-eval'/);
}

test('the page shell and its scripts carry the security headers', async ({ request }) => {
	const shell = await request.get('/');
	expect(shell.status()).toBe(200);
	expectSecurityHeaders(shell);
	const script = /\/_app\/immutable\/[\w./-]+\.js/.exec(await shell.text())?.[0];
	expect(script, 'the shell names a script').toBeDefined();

	const asset = await request.get(script ?? '');

	expect(asset.status()).toBe(200);
	expectSecurityHeaders(asset);
});

test('the content security policy blocks an injected script', async ({ page }) => {
	const problems = await watchForProblems(page);
	await page.goto('/sign-in');
	await expect(signInHeading(page)).toBeVisible();

	const ran = await page.evaluate(() => {
		const script = document.createElement('script');
		script.textContent = 'window.injected = true';
		document.body.append(script);
		return 'injected' in window;
	});

	expect(ran).toBe(false);
	await expect.poll(() => problems.join('\n')).toContain('CSP script-src');
});

test('using the panel causes no console errors or policy violations', async ({ page }) => {
	const problems = await watchForProblems(page, [
		['/api/v1/auth/session', 401],
		['/api/v1/auth/login', 401],
		['/api/v1/auth/login', 422]
	]);
	const admin = await newAdmin();
	await page.goto('/');
	await expect(signInHeading(page)).toBeVisible();
	await page.waitForLoadState('networkidle');
	await answerTo(page, () => signInButton(page).click());
	await answerTo(page, () => submitSignIn(page, freshName('nobody'), 'wrong-password'));
	await signInThroughForm(page, admin);
	await expectHome(page);
	await page.reload();
	await expectHome(page);
	await openUserMenu(page, admin.name);
	await signOutItem(page).click();
	await expect(signInHeading(page)).toBeVisible();
	await page.goto('/no/such/page');
	await expect(notFoundHeading(page)).toBeVisible();
	await page.waitForLoadState('networkidle');

	expect(problems).toEqual([]);
});

test('sign-in fits the screen and passes the accessibility check', async ({ page }) => {
	await page.goto('/sign-in');
	await expect(signInHeading(page)).toBeVisible();

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('sign-in with errors fits the screen and passes the accessibility check', async ({ page }) => {
	await page.goto('/sign-in');
	await answerTo(page, () => signInButton(page).click());
	await expect(page.getByRole('alert')).toBeVisible();

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('the server list fits the screen and passes the accessibility check', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('the user menu fits the screen and passes the accessibility check', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);
	await openUserMenu(page);

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('the not-found page fits the screen and passes the accessibility check', async ({ page }) => {
	await page.goto('/no/such/page');
	await expect(notFoundHeading(page)).toBeVisible();

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});
