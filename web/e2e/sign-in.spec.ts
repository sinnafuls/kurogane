import type { Page } from '@playwright/test';
import { createAdmin } from './support/backend';
import { panelUrl, password } from './support/env';
import {
	answerTo,
	codeField,
	expect,
	expectHome,
	finishAnimations,
	freshName,
	isPhone,
	loginField,
	newAdmin,
	passwordField,
	sessionCookie,
	sessionCookieName,
	settle,
	signInButton,
	signInByApi,
	signInHeading,
	signInThroughForm,
	submitSignIn,
	tabTo,
	test
} from './support/fixtures';

const alerts = (page: Page) => page.getByRole('alert');

/** The text a field is described by, and whether any of it sits inside the alert. */
function description(field: ReturnType<typeof loginField>) {
	return field.evaluate((input) => {
		const ids = (input.getAttribute('aria-describedby') ?? '').split(/\s+/).filter(Boolean);
		const elements = ids.flatMap((id) => document.getElementById(id) ?? []);
		return {
			text: elements.map((element) => element.textContent?.trim()).join(' '),
			insideAlert: elements.some((element) => element.closest('[role="alert"]') !== null)
		};
	});
}

async function expectFieldError(field: ReturnType<typeof loginField>): Promise<void> {
	await expect(field).toHaveAttribute('aria-invalid', 'true');
	await expect.poll(async () => (await description(field)).text).not.toBe('');
	expect((await description(field)).insideAlert).toBe(false);
}

test('signs in through the form and lands on the server list', async ({ page }) => {
	const admin = await newAdmin();
	await page.goto('/sign-in');
	await expect(signInHeading(page)).toBeVisible();

	await signInThroughForm(page, admin);

	await expectHome(page);
	expect(await sessionCookie(page)).toMatchObject({
		httpOnly: true,
		secure: true,
		sameSite: 'Lax',
		path: '/'
	});
	expect(await page.evaluate(() => document.cookie)).not.toContain(sessionCookieName);
});

test('stays signed in after a reload', async ({ page }) => {
	const admin = await newAdmin();
	await page.goto('/sign-in');
	await signInThroughForm(page, admin);
	await expectHome(page);

	await page.reload();

	await expectHome(page);
});

test('shows one alert and stays on the page after a wrong password', async ({ page }) => {
	const admin = await newAdmin('mistyped');
	await page.goto('/sign-in');

	const status = await answerTo(page, () =>
		submitSignIn(page, admin.name, 'not-the-password-at-all')
	);

	expect(status).toBe(401);
	await expect(alerts(page)).toHaveCount(1);
	await expect(alerts(page)).toHaveText(/\S/);
	await expect(page).toHaveURL((url) => url.pathname === '/sign-in');
	expect(await sessionCookie(page)).toBeUndefined();

	// The next, correct attempt goes through.
	await signInThroughForm(page, admin);
	await expectHome(page);
});

test('shows the same message for an unknown name as for a wrong password', async ({ page }) => {
	const name = freshName('known');
	createAdmin(name);
	const messageAfter = async (login: string) => {
		await page.goto('/sign-in');
		await submitSignIn(page, login, 'not-the-password-at-all');
		await expect(alerts(page)).toHaveText(/\S/);
		return alerts(page).innerText();
	};

	const known = await messageAfter(name);
	const unknown = await messageAfter(freshName('nobody'));

	expect(unknown).toBe(known);
});

test('shows an alert when there have been too many attempts', async ({ page }) => {
	const name = freshName('guessed');
	for (let attempt = 0; attempt < 10; attempt++) {
		const reply = await page.request.post('/api/v1/auth/login', {
			headers: { origin: panelUrl },
			data: { login: name, password: 'not-the-password-at-all' }
		});
		expect(reply.status()).toBe(401);
	}
	await page.goto('/sign-in');

	const status = await answerTo(page, () => submitSignIn(page, name));

	expect(status).toBe(429);
	await expect(alerts(page)).toHaveCount(1);
	await expect(alerts(page)).toHaveText(/\S/);
	await expect(page).toHaveURL((url) => url.pathname === '/sign-in');
});

test('marks both fields as required without letting the browser block them', async ({ page }) => {
	await page.goto('/sign-in');

	for (const field of [loginField(page), passwordField(page)]) {
		await expect(field).toHaveAttribute('aria-required', 'true');
		await expect(field).not.toHaveAttribute('required');
	}
});

test('shows the panel’s message beside each empty field', async ({ page }) => {
	await page.goto('/sign-in');

	const status = await answerTo(page, () => signInButton(page).click());

	expect(status).toBe(422);
	await expect(alerts(page)).toHaveCount(1);
	await expect(alerts(page)).toHaveText(/\S/);
	await expectFieldError(loginField(page));
	await expectFieldError(passwordField(page));
});

test('sends an over-long name to the panel and marks only that field', async ({ page }) => {
	await page.goto('/sign-in');

	const status = await answerTo(page, () => submitSignIn(page, 'a'.repeat(255)));

	expect(status).toBe(422);
	await expect(alerts(page)).toHaveCount(1);
	await expectFieldError(loginField(page));
	await expect(passwordField(page)).not.toHaveAttribute('aria-invalid', 'true');
});

test('signs in by keyboard alone, with focus visible on every step', async ({ page }) => {
	const admin = await newAdmin();
	await page.goto('/sign-in');
	const look = (target: ReturnType<typeof loginField>) =>
		target.evaluate((element) => {
			const style = getComputedStyle(element);
			const outline =
				style.outlineStyle === 'none' ? '' : `${style.outlineWidth} ${style.outlineColor}`;
			return [outline, style.boxShadow, style.borderColor, style.backgroundColor].join('|');
		});
	const focused = async (target: ReturnType<typeof loginField>) => {
		await tabTo(page, target);
		await finishAnimations(page);
		return look(target);
	};
	const differsFrom = (target: ReturnType<typeof loginField>, whenFocused: string) =>
		expect.poll(() => look(target), 'focus looks like no focus').not.toBe(whenFocused);

	const login = await focused(loginField(page));
	await page.keyboard.type(admin.name);
	const secret = await focused(passwordField(page));
	await differsFrom(loginField(page), login);
	await page.keyboard.type(password);
	const button = await focused(signInButton(page));
	await differsFrom(passwordField(page), secret);
	await page.keyboard.press('Shift+Tab');
	await differsFrom(signInButton(page), button);
	await tabTo(page, signInButton(page));
	await page.keyboard.press('Enter');

	// The code is asked for next, with focus in its field.
	await expect(codeField(page)).toBeFocused();
	await page.keyboard.type(await admin.app.code());
	await page.keyboard.press('Enter');

	await expectHome(page);
});

/** True once any script the page loaded contains the 3D renderer. */
function watchFor3d(page: Page): () => Promise<boolean> {
	const scripts: Promise<string>[] = [];
	page.on('response', (response) => {
		if (response.request().resourceType() === 'script') {
			scripts.push(response.text().catch(() => ''));
		}
	});
	return async () => (await Promise.all(scripts)).some((code) => code.includes('WebGLRenderer:'));
}

test('shows the 3D tile on a desktop screen and never loads it on a phone', async ({ page }) => {
	const loaded3d = watchFor3d(page);
	await page.goto('/sign-in');
	await expect(signInButton(page)).toBeVisible();
	const webgl = await page.evaluate(() => !!document.createElement('canvas').getContext('webgl2'));
	expect(webgl, 'this browser has no WebGL, so the tile cannot be tested').toBe(true);

	if (isPhone(page)) {
		await settle(page);
		await expect(page.locator('canvas')).toHaveCount(0);
		expect(await loaded3d()).toBe(false);
	} else {
		await expect(page.locator('canvas')).toBeVisible();
		await expect.poll(loaded3d).toBe(true);
	}
});

test('shows no canvas on sign-in when reduced motion is preferred', async ({ page }) => {
	await page.emulateMedia({ reducedMotion: 'reduce' });

	await page.goto('/sign-in');
	await expect(signInButton(page)).toBeVisible();
	await settle(page);

	await expect(page.locator('canvas')).toHaveCount(0);
});

test('shows no canvas on sign-in without WebGL', async ({ page }) => {
	await page.addInitScript(() => {
		const original = HTMLCanvasElement.prototype.getContext;
		HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, type: string) {
			return type.includes('webgl') ? null : original.call(this, type);
		} as typeof original;
	});

	await page.goto('/sign-in');
	await expect(signInButton(page)).toBeVisible();
	await settle(page);

	await expect(page.locator('canvas')).toHaveCount(0);
});

test('loads none of the 3D code on the server list', async ({ page }) => {
	const loaded3d = watchFor3d(page);
	await signInByApi(page);

	await page.goto('/');
	await expectHome(page);
	await settle(page);

	expect(await loaded3d()).toBe(false);
});
