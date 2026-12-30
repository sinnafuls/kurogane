// The extension endpoints and `/extension-files/**` are MOCKED here with `page.route`; the frame
// and the browser are real. Playwright turns the popup blocker off unless it is told not to, and
// its headless shell has none, so these run in the whole Chromium, in a file of their own.
import type { Page } from '@playwright/test';
import { mockApi } from './support/mock';
import { expect, soon, test, type Fleet } from './support/panel';

test.use({
	channel: 'chromium',
	launchOptions: { ignoreDefaultArgs: ['--disable-popup-blocking'] }
});

const file = `/extension-files/${'a'.repeat(64)}/open.html`;

/** As an extension does it: a click, a call to the module, and then the link. */
const body = `<!doctype html><meta charset="utf-8"><button id="go" hidden>Go</button>
<script>
addEventListener('message', (message) => {
	if (!message.data || message.data.kurogane !== 1) return;
	const port = message.ports[0];
	const answers = {};
	let count = 0;
	const ask = (method, params) =>
		new Promise((resolve) => {
			answers[++count] = resolve;
			port.postMessage({ id: count, method, params });
		});
	port.onmessage = (reply) => answers[reply.data.id]?.(reply.data);
	port.postMessage({ ready: true });
	const go = document.getElementById('go');
	go.hidden = false;
	go.onclick = async () => {
		const { ok } = await ask('call', { method: 'link', input: null });
		await ask('open', { url: ok });
	};
});
</script>`;

/** A module that takes `waits` milliseconds to answer with the address. */
async function shown(page: Page, fleet: Fleet, waits: number) {
	const server = await fleet.running();
	await page.route(
		(url) => url.pathname.startsWith('/extension-files/'),
		(route) => route.fulfill({ contentType: 'text/html', body })
	);
	await mockApi(page, /^\/servers\/[^/]+\/extensions$/, () => [
		200,
		{
			actions: [],
			items: [
				{
					extension: 'quick-commands',
					name: 'Quick commands',
					slot: 'console.below',
					title: null,
					page: file
				}
			]
		}
	]);
	await page.route('**/extensions/quick-commands/call', async (route) => {
		await new Promise((resolve) => setTimeout(resolve, waits));
		await route.fulfill({ json: { result: '/account' } });
	});
	await page.goto(`/servers/${server.id}`);
	const go = page.frameLocator('iframe').getByRole('button', { name: 'Go' });
	await expect(go).toBeVisible(soon);
	return go;
}

test('a link that follows a click and a call opens in a new tab', async ({ page, fleet }) => {
	const go = await shown(page, fleet, 500);
	const [tab] = await Promise.all([page.context().waitForEvent('page'), go.click()]);
	await expect(tab).toHaveURL(/\/account$/);
	expect(await tab.evaluate(() => window.opener)).toBeNull();
	await expect(page.getByRole('button', { name: 'Open link' })).toHaveCount(0);
});

test('a link that comes too late for the click is asked about', async ({ page, fleet }) => {
	test.slow();
	const go = await shown(page, fleet, 6000);
	// The blocker is on: without a click that is still fresh, a tab is not opened. What a test
	// runs in the page counts as a click, so nothing looks at the page while it waits.
	await page.evaluate(() => {
		setTimeout(() => {
			(window as any).blocked = window.open('/account', '_blank') === null;
		}, 6000);
	});
	await page.waitForTimeout(6500);
	expect(await page.evaluate(() => (window as any).blocked)).toBe(true);

	// The evaluation above was a click too; let it go stale.
	await page.waitForTimeout(6000);
	await go.click();
	await page.waitForTimeout(7000);
	const open = page.getByRole('button', { name: 'Open link' });
	await expect(open).toBeVisible(soon);
	await expect(page.getByText(`${new URL(page.url()).origin}/account`)).toBeVisible();
	expect(page.context().pages()).toHaveLength(1);

	const [tab] = await Promise.all([page.context().waitForEvent('page'), open.click()]);
	await expect(tab).toHaveURL(/\/account$/);
	await expect(open).toHaveCount(0);
});
