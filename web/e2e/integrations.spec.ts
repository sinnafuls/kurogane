// The admin's settings for mod sources. Trying a source out, and so saving a key, asks it over
// the internet, which is answered here; the rest is the panel's own.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	watchForProblems
} from './support/fixtures';
import { expect, soon, test, type Fleet } from './support/panel';

const title = (page: Page) => page.getByRole('heading', { level: 2, name: 'Mod sources' });

async function open(page: Page, fleet: Fleet): Promise<void> {
	await fleet.signIn();
	await page.goto('/admin/integrations');
	await expect(title(page)).toBeVisible(soon);
}

test('a key is sent once and then only its end is shown', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const key = 'made-up-key-for-a-test-abcd';
	const curseforge = {
		source: 'curseforge',
		enabled: false,
		needs_key: true,
		last_four: 'abcd',
		tested_at: new Date().toISOString(),
		problem: null,
		provides: ['mods', 'plugins', 'modpacks']
	};
	const sent: unknown[] = [];
	await page.route('**/api/v1/admin/integrations/curseforge', (route) => {
		sent.push(route.request().postDataJSON());
		return route.fulfill({ json: curseforge });
	});
	await open(page, fleet);
	await expect(page.getByRole('switch', { name: 'Use CurseForge' })).toBeDisabled();

	await page.getByLabel('CurseForge API key').fill(key);
	await page.getByRole('button', { name: 'Save key of CurseForge' }).click();

	await expect(page.getByText('API key ending in abcd')).toBeVisible();
	await expect(page.getByLabel('CurseForge API key')).toHaveCount(0);
	expect(sent).toEqual([{ key }]);
	const kept = await page.evaluate(() =>
		JSON.stringify([location.href, { ...localStorage }, { ...sessionStorage }])
	);
	expect(kept).not.toContain(key);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(problems).toEqual([]);
});

test('who may install and whether a backup is made are saved', async ({ page, fleet }) => {
	// Both sizes share one panel, and these are settings of all of it.
	await open(page, fleet);
	test.skip(isPhone(page), 'changes settings of the whole panel');
	const backup = page.getByRole('switch', { name: 'Back up before changes' });
	const members = page.getByRole('button', { name: 'Server members' });
	const admins = page.getByRole('button', { name: 'Admins only' });
	const was = await members.getAttribute('aria-pressed');

	await backup.click();
	await expect(page.getByText('Nothing can be rolled back')).toBeVisible();
	await (was === 'true' ? admins : members).click();
	await expect(members).toHaveAttribute('aria-pressed', was === 'true' ? 'false' : 'true');
	await page.reload();
	await expect(backup).not.toBeChecked(soon);
	await expectNoSeriousViolations(page);

	await backup.click();
	await expect(page.getByText('Nothing can be rolled back')).toHaveCount(0);
	await (was === 'true' ? members : admins).click();
	await expect(members).toHaveAttribute('aria-pressed', was ?? 'false');
});

test('uMod is off until it is turned on, and says what using it means', async ({ page, fleet }) => {
	await open(page, fleet);
	await expect(page.getByRole('switch', { name: 'Use uMod' })).not.toBeChecked();
	await expect(page.getByText('uMod has not stated whether panels may use')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});
