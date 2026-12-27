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

async function open(page: Page, address: string): Promise<void> {
	await page.goto(address);
	const content = address.startsWith('/preview')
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
