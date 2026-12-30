// What a browser tab and a chat app that shows a preview of a link take from the page.
import { expect, test } from '@playwright/test';

test('the page has an icon and a preview, at whole addresses of this panel', async ({
	page,
	request
}) => {
	await page.goto('/sign-in');
	const { origin } = new URL(page.url());
	const meta = (property: string) => page.locator(`meta[property="${property}"]`);
	await expect(meta('og:title')).toHaveAttribute('content', 'Kurogane');
	await expect(meta('og:url')).toHaveAttribute('content', `${origin}/`);
	await expect(meta('og:image')).toHaveAttribute('content', `${origin}/preview.png`);

	for (const [path, type] of [
		['/preview.png', 'image/png'],
		['/apple-touch-icon.png', 'image/png'],
		['/favicon.svg', 'image/svg+xml'],
		['/favicon.ico', 'image/x-icon']
	]) {
		const response = await request.get(path);
		expect(response.status(), path).toBe(200);
		expect(response.headers()['content-type'], path).toBe(type);
	}
});
