// The panel every test shares has no nodes and no servers, which is what these are about.
import {
	expect,
	expectHome,
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	signInByApi,
	test
} from './support/fixtures';

test('the empty server list offers New server once', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);

	await expect(page.getByRole('link', { name: /^New(\s+server)?$/ })).toHaveCount(1);
	await expect(page.getByRole('button', { name: /^New(\s+server)?$/ })).toHaveCount(0);
	// With nothing to filter, a phone gets no filter button.
	await expect(page.getByRole('button', { name: 'Filter servers' })).toHaveCount(0);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('the palette of a panel without servers says so and still lists the pages', async ({
	page
}) => {
	await signInByApi(page);
	await page.goto('/');
	await expectHome(page);

	if (isPhone(page)) await page.getByRole('button', { name: 'Search', exact: true }).click();
	else await page.keyboard.press('Control+k');

	const palette = page.getByRole('dialog', { name: 'Search' });
	await expect(palette.getByText('No server has been created on this panel yet.')).toBeVisible();
	await expect(palette.getByRole('option')).toHaveText([
		'Servers',
		'Private networks',
		'Overview',
		'Nodes',
		'Templates',
		'Template catalogue',
		'Backup storage',
		'Database hosts',
		'Mounts',
		'Integrations',
		'Extensions',
		'Users',
		'Branding',
		'Email',
		'Notifications',
		'Migration',
		'Audit log',
		'New server',
		'About'
	]);
	await expectNoSeriousViolations(page);
});
