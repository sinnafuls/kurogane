// The pages that exist only under `vite dev`.
import type { Page } from '@playwright/test';
import { devPages, devUrl } from './support/env';
import {
	expect,
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	notFoundHeading,
	settle,
	test,
	watchForProblems
} from './support/fixtures';

test.use({ baseURL: devUrl });

// `vite dev` answers on one thread with hundreds of modules for each page, so eight pages at once
// keep each other waiting past the time a test allows. In order, only one per project loads.
test.describe.configure({ mode: 'default' });

async function open(page: Page, address: string): Promise<void> {
	await page.goto(address);
	// The sample server's pages name it; the others have a heading of their own.
	const content = address.startsWith('/preview/servers')
		? page.getByText('survival-smp')
		: page.getByRole('heading', { level: 1 });
	await expect(content.filter({ visible: true }).first()).toBeVisible();
	await expect(notFoundHeading(page)).toHaveCount(0);
}

for (const address of devPages) {
	test(`${address} renders without console errors`, async ({ page }) => {
		const problems = await watchForProblems(page);

		await open(page, address);
		await settle(page);

		expect(problems).toEqual([]);
	});

	test(`${address} does not scroll sideways`, async ({ page }) => {
		await open(page, address);

		await expectNoSidewaysScrolling(page);
	});

	test(`${address} passes the accessibility check`, async ({ page }) => {
		await open(page, address);

		await expectNoSeriousViolations(page);
	});
}
