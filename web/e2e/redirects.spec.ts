import type { Page } from '@playwright/test';
import { panelUrl } from './support/env';
import {
	expect,
	expectHome,
	expectNothingPrivate,
	newAdmin,
	notFoundHeading,
	signInByApi,
	signInHeading,
	signInThroughForm,
	test
} from './support/fixtures';

const signInWith = (next: string) => `/sign-in?next=${encodeURIComponent(next)}`;

/** Answers for every other site, and records that it was asked. */
async function watchForDepartures(page: Page): Promise<string[]> {
	const departures: string[] = [];
	await page.context().route(
		(url) => url.hostname.endsWith('evil.example'),
		async (route) => {
			departures.push(route.request().url());
			await route.fulfill({ contentType: 'text/html', body: 'another site' });
		}
	);
	page.on('dialog', (dialog) => {
		departures.push(`script ran: ${dialog.message()}`);
		void dialog.dismiss();
	});
	return departures;
}

test('sends a signed-out visitor to sign in and brings them back', async ({ page }) => {
	const admin = await newAdmin();
	await page.goto('/');

	await expect(signInHeading(page)).toBeVisible();
	await expect(page).toHaveURL(
		(url) => url.pathname === '/sign-in' && url.searchParams.get('next') === '/'
	);
	await expectNothingPrivate(page, admin.name);

	await signInThroughForm(page, admin);
	await expectHome(page);
});

test('goes to the page named in next after signing in', async ({ page }) => {
	const admin = await newAdmin();
	await page.goto(signInWith('/not-a-page'));

	await signInThroughForm(page, admin);

	await expect(page).toHaveURL(`${panelUrl}/not-a-page`);
	await expect(notFoundHeading(page)).toBeVisible();
});

test('sends a signed-in visitor of sign-in to the page named in next', async ({ page }) => {
	await signInByApi(page);

	await page.goto(signInWith('/not-a-page'));

	await expect(page).toHaveURL(`${panelUrl}/not-a-page`);
	await expect(notFoundHeading(page)).toBeVisible();
});

test('sends a signed-in visitor of sign-in home when there is no next', async ({ page }) => {
	await signInByApi(page);

	await page.goto('/sign-in');

	await expectHome(page);
});

const hostile = [
	'//evil.example',
	'//evil.example/path',
	'https://evil.example/',
	'https:evil.example',
	'/\\evil.example',
	'\\\\evil.example',
	'\\/evil.example',
	// Browsers drop tabs and newlines from addresses, which turns these into "//".
	'/\t/evil.example',
	'/\n/evil.example',
	' //evil.example',
	'javascript:alert(document.domain)',
	'data:text/html,<p>elsewhere</p>',
	'evil.example',
	// A whole address is not a path, even when it is this site's.
	`${panelUrl}/not-a-page`
];

for (const next of hostile) {
	const shown = JSON.stringify(next);

	test(`goes home after signing in when next is ${shown}`, async ({ page }) => {
		const departures = await watchForDepartures(page);
		const admin = await newAdmin();
		await page.goto(signInWith(next));

		await signInThroughForm(page, admin);

		await expectHome(page);
		await expect(page).toHaveURL(`${panelUrl}/`);
		expect(departures).toEqual([]);
	});

	test(`sends a signed-in visitor home when next is ${shown}`, async ({ page }) => {
		const departures = await watchForDepartures(page);
		await signInByApi(page);

		await page.goto(signInWith(next));

		await expectHome(page);
		await expect(page).toHaveURL(`${panelUrl}/`);
		expect(departures).toEqual([]);
	});
}

// These are paths on this site that turn into "//evil.example" once their dots are
// resolved. Where they end up is open, as long as it is here.
for (const next of ['/.//evil.example', '/..//evil.example', '/%2e//evil.example']) {
	test(`stays on this site after signing in when next is ${next}`, async ({ page }) => {
		const departures = await watchForDepartures(page);
		const admin = await newAdmin();
		await page.goto(signInWith(next));

		await signInThroughForm(page, admin);

		await expect(page).toHaveURL((url) => url.origin === panelUrl && url.pathname !== '/sign-in');
		await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
		expect(departures).toEqual([]);
	});
}
