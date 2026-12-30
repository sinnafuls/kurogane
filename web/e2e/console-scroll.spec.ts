// The terminal of the console page: scrolling, the run it shows and how it draws.
import type { Page } from '@playwright/test';
import {
	consoleLog,
	expect,
	expectState,
	openServer,
	powerButton,
	soon,
	test,
	type TestServer
} from './support/panel';

/**
 * Refuses WebGL2, so xterm keeps the DOM renderer and its rows can be read. Only a script of
 * the test can do this: the page has no switch for it.
 */
async function withoutWebgl(page: Page) {
	await page.addInitScript(() => {
		const real = HTMLCanvasElement.prototype.getContext;
		HTMLCanvasElement.prototype.getContext = function (this: HTMLCanvasElement, ...args: any[]) {
			return args[0] === 'webgl2' ? null : (real as any).apply(this, args);
		} as typeof real;
	});
}

/** The rows on screen, without the empty ones. */
async function rows(page: Page): Promise<string> {
	const texts = await page.locator('.xterm-rows > div').allTextContents();
	return texts
		.map((text) => text.replaceAll('\u00a0', ' ').trimEnd())
		.filter((text) => text !== '')
		.join('\n');
}

const offlineRow = 'container@akagane~ Server offline';
const jump = (page: Page) => page.getByRole('button', { name: 'Jump to latest' });
const numbered = (from: number, to: number) =>
	Array.from({ length: to - from + 1 }, (_, index) => `line-${from + index}.`);

async function open(page: Page, server: TestServer) {
	await openServer(page, server);
	await expectState(page, 'Running');
	await expect.poll(() => rows(page), soon).toContain('Done (1.0s)!');
}

/** Turns the wheel over the output. */
async function wheel(page: Page, delta: number) {
	await page.locator('.xterm').hover();
	await page.mouse.wheel(0, delta);
}

/** How many times the top row changes, frame by frame, over one notch of the wheel. */
async function steps(page: Page): Promise<number> {
	await page.locator('.xterm').hover();
	const counted = page.evaluate(
		() =>
			new Promise<number>((done) => {
				const top = () => document.querySelector('.xterm-rows > div')?.textContent;
				let before = top();
				let changes = 0;
				const began = performance.now();
				const frame = () => {
					const now = top();
					if (now !== before) changes += 1;
					before = now;
					if (performance.now() - began < 600) requestAnimationFrame(frame);
					else done(changes);
				};
				requestAnimationFrame(frame);
			})
	);
	await page.mouse.wheel(0, -200);
	return counted;
}

test('the view stays where one reads while output arrives, until jumping to the latest', async ({
	page,
	fleet
}) => {
	await withoutWebgl(page);
	const server = await fleet.running();
	const { fake } = server.node;
	await open(page, server);
	fake.say(server.id, ...numbered(1, 200));
	await expect.poll(() => rows(page), soon).toContain('line-200.');
	await expect(jump(page)).toHaveCount(0);

	await wheel(page, -600);
	await expect(jump(page)).toBeVisible();
	await page.waitForTimeout(300);
	const read = await rows(page);
	fake.say(server.id, ...numbered(201, 300));
	await expect(consoleLog(page)).toContainText('line-300.', soon);
	expect(await rows(page)).toBe(read);

	await jump(page).click();
	await expect.poll(() => rows(page)).toContain('line-300.');
	await expect(jump(page)).toHaveCount(0);
	// At the bottom again, the view follows.
	fake.say(server.id, ...numbered(301, 320));
	await expect.poll(() => rows(page), soon).toContain('line-320.');
});

test('one can scroll up while output keeps coming', async ({ page, fleet }) => {
	await withoutWebgl(page);
	const server = await fleet.running();
	const { fake } = server.node;
	await open(page, server);
	fake.say(server.id, ...numbered(1, 200));
	await expect.poll(() => rows(page), soon).toContain('line-200.');

	let next = 201;
	const flow = setInterval(() => fake.say(server.id, ...numbered(next, (next += 10) - 1)), 20);
	try {
		await page.locator('.xterm textarea').focus();
		await page.keyboard.press('ArrowUp');
		await expect(jump(page)).toBeVisible();
		await page.keyboard.press('End');
		await expect(jump(page)).toHaveCount(0);
		await wheel(page, -100);
		await expect(jump(page)).toBeVisible();
	} finally {
		clearInterval(flow);
	}
});

test('scrolling is smooth, and not when less motion is asked for', async ({ page, fleet }) => {
	await withoutWebgl(page);
	const server = await fleet.running();
	await open(page, server);
	server.node.fake.say(server.id, ...numbered(1, 200));
	await expect.poll(() => rows(page), soon).toContain('line-200.');

	await expect.poll(() => steps(page)).toBeGreaterThan(1);
	// The setting is followed without loading the page again.
	await page.emulateMedia({ reducedMotion: 'reduce' });
	await expect.poll(() => steps(page)).toBe(1);
});

test('only the current run is shown, and the last one when the server is off', async ({
	page,
	fleet
}) => {
	await withoutWebgl(page);
	const server = await fleet.running();
	const { fake } = server.node;
	await open(page, server);
	const earlier = page.getByRole('button', { name: /earlier output$/ });
	fake.say(server.id, 'from the first run');
	await expect.poll(() => rows(page), soon).toContain('from the first run');
	await expect(earlier).toHaveCount(0);
	expect(await rows(page)).not.toContain(offlineRow);

	await powerButton(page, 'Stop').click();
	await expectState(page, 'Offline');
	await expect.poll(() => rows(page)).toContain(offlineRow);
	expect(await rows(page)).toContain('from the first run');
	await expect(consoleLog(page)).toContainText(offlineRow);

	await powerButton(page, 'Start').click();
	await expectState(page, 'Running');
	await expect.poll(() => rows(page), soon).toContain('Done (1.0s)!');
	await expect.poll(() => rows(page)).not.toContain('from the first run');
	expect(await rows(page)).not.toContain(offlineRow);
	await expect(consoleLog(page)).not.toContainText('from the first run');

	await page.getByRole('button', { name: 'Show earlier output' }).click();
	await expect.poll(() => rows(page)).toContain('from the first run');
	await page.getByRole('button', { name: 'Hide earlier output' }).click();
	await expect.poll(() => rows(page)).not.toContain('from the first run');

	// Seen first when off, the runs cannot be told apart, so everything is shown.
	await powerButton(page, 'Stop').click();
	await expectState(page, 'Offline');
	await page.reload();
	// The row can be drawn before the history arrives.
	await expect.poll(() => rows(page), soon).toContain('from the first run');
	expect(await rows(page)).toContain(offlineRow);
	await expect(earlier).toHaveCount(0);
});

test('without WebGL the console draws as before', async ({ page, fleet }) => {
	await withoutWebgl(page);
	const server = await fleet.running();
	await open(page, server);
	await expect(page.locator('.xterm canvas')).toHaveCount(0);
});

test('a lost WebGL context falls back without losing output', async ({ page, fleet }) => {
	const server = await fleet.running();
	await openServer(page, server);
	await expectState(page, 'Running');
	const canvas = page.locator('.xterm-screen canvas:not([class])');
	await expect(canvas).toHaveCount(1, soon);
	await canvas.evaluate((element: HTMLCanvasElement) =>
		element.getContext('webgl2')!.getExtension('WEBGL_lose_context')!.loseContext()
	);
	await expect.poll(() => rows(page), soon).toContain('Done (1.0s)!');
	server.node.fake.say(server.id, 'after the loss');
	await expect.poll(() => rows(page), soon).toContain('after the loss');
});

test('the view stays on what one reads while old rows are dropped', async ({ page, fleet }) => {
	await withoutWebgl(page);
	const server = await fleet.running();
	const { fake } = server.node;
	await open(page, server);
	// More than the terminal keeps, so every new row drops an old one.
	for (let from = 1; from <= 6001; from += 500) fake.say(server.id, ...numbered(from, from + 499));
	await expect.poll(() => rows(page), soon).toContain('line-6500.');

	await wheel(page, -2000);
	await expect(jump(page)).toBeVisible();
	await page.waitForTimeout(300);
	const read = await rows(page);
	fake.say(server.id, ...numbered(6501, 6600));
	await expect(consoleLog(page)).toContainText('line-6600.', soon);
	expect(await rows(page)).toBe(read);
});
