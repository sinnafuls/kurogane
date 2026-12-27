import { expireSession } from './support/backend';
import { adminName } from './support/env';
import {
	expect,
	expectHome,
	expectNothingPrivate,
	isPhone,
	openMenuButton,
	openUserMenu,
	sessionCookie,
	signInByApi,
	signInHeading,
	signOutItem,
	tabTo,
	test,
	userButton
} from './support/fixtures';

test('signs out from the user menu', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);

	await openUserMenu(page);
	await signOutItem(page).click();

	await expect(signInHeading(page)).toBeVisible();
	await expect(page).toHaveURL((url) => url.pathname === '/sign-in');
	await expectNothingPrivate(page);
	expect(await sessionCookie(page)).toBeUndefined();
	expect((await page.request.get('/api/v1/auth/session')).status()).toBe(401);
	await page.goto('/');
	await expect(signInHeading(page)).toBeVisible();
});

test('signs out by keyboard alone', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);

	if (isPhone(page)) {
		await tabTo(page, openMenuButton(page));
		await page.keyboard.press('Enter');
	}
	await tabTo(page, userButton(page));
	await page.keyboard.press('Enter');
	await expect(signOutItem(page)).toBeVisible();
	for (let presses = 0; presses < 10; presses++) {
		if (await signOutItem(page).evaluate((item) => item === document.activeElement)) break;
		await page.keyboard.press('ArrowDown');
	}
	await expect(signOutItem(page)).toBeFocused();
	await page.keyboard.press('Enter');

	await expect(signInHeading(page)).toBeVisible();
	expect((await page.request.get('/api/v1/auth/session')).status()).toBe(401);
});

test('shows nothing private on going back after signing out', async ({ page }) => {
	// Notes anything private that is drawn, however briefly, in this or a later document.
	await page.addInitScript((name) => {
		new MutationObserver(() => {
			const text = document.body?.innerText ?? '';
			if (text.includes('No servers yet') || text.includes(name)) {
				sessionStorage.setItem('saw-private', 'yes');
			}
		}).observe(document, { subtree: true, childList: true, characterData: true });
	}, adminName);
	const sawPrivate = () => page.evaluate(() => sessionStorage.getItem('saw-private'));
	await signInByApi(page);
	// Two private entries, so that there is one to go back to even if signing out
	// replaces the current one.
	await page.goto('/?first');
	await page.goto('/');
	await expectHome(page);
	expect(await sawPrivate(), 'the watcher sees the signed-in page').toBe('yes');
	await openUserMenu(page);
	await signOutItem(page).click();
	await expect(signInHeading(page)).toBeVisible();
	await page.evaluate(() => sessionStorage.removeItem('saw-private'));

	await page.goBack();

	await expect(signInHeading(page)).toBeVisible();
	await expectNothingPrivate(page);
	expect(await sawPrivate()).toBeNull();
});

test('asks to sign in again when the session has expired', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);
	const cookie = await sessionCookie(page);
	expect(cookie).toBeDefined();
	expireSession(cookie?.value ?? '');

	await page.reload();

	await expect(signInHeading(page)).toBeVisible();
	await expect(page).toHaveURL(
		(url) => url.pathname === '/sign-in' && url.searchParams.get('next') === '/'
	);
	await expectNothingPrivate(page);
});
