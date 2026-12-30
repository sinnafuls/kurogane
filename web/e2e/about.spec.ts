import {
	expect,
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	isPhone,
	openMenuButton,
	signInByApi,
	test
} from './support/fixtures';

test('the About page is in the user menu and says what is running', async ({ page }) => {
	await signInByApi(page);
	await page.goto('/');

	if (isPhone(page)) await openMenuButton(page).click();
	await page.getByRole('button', { name: /Admin$/ }).click();
	await page.getByRole('menuitem', { name: 'About' }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'About' })).toBeVisible();
	await expect(page.getByRole('heading', { level: 2, name: 'Kurogane' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'AGPL-3.0-only' })).toHaveAttribute(
		'href',
		'https://www.gnu.org/licenses/agpl-3.0.html'
	);
	await expect(page.getByRole('link', { name: /^https:\/\/github\.com\// })).toBeVisible();
	await expect(page.getByText('Kurogane sends no telemetry.')).toBeVisible();
	await expect(page.getByRole('link', { name: 'Web app' })).toHaveAttribute(
		'href',
		'/licenses.txt'
	);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.emulateMedia({ colorScheme: 'light' });
	await page.evaluate(() => localStorage.setItem('kurogane:theme', 'light'));
	await page.reload();
	await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
	await expect(page.getByRole('heading', { level: 2, name: 'Kurogane' })).toBeVisible();
	await expectNoSeriousViolations(page);
});

test('the licences of the programs are linked only when the panel has them', async ({ page }) => {
	await signInByApi(page);
	// What the panel answers for a file it does not have: the page of the app.
	let type = 'text/html';
	await page.route('**/rust-licenses.txt', (route) =>
		route.fulfill({ status: 200, contentType: type, body: '' })
	);
	const link = page.getByRole('link', { name: 'Panel and daemon' });

	await page.goto('/about');
	await expect(page.getByRole('link', { name: 'Web app' })).toBeVisible();
	await expect(link).toHaveCount(0);

	type = 'text/plain; charset=utf-8';
	await page.reload();
	await expect(link).toHaveAttribute('href', '/rust-licenses.txt');
});
