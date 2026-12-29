// Importing an egg, as design 21 draws it: choose, read the report, change the YAML, add.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	watchForProblems
} from './support/fixtures';
import { expect, soon } from './support/panel';
import { fixtureEgg, templateNamed, test } from './support/templates';

const heading = (page: Page) => page.getByRole('heading', { level: 1, name: 'Import egg' });
const pasteBox = (page: Page) => page.getByRole('textbox', { name: "Or paste the egg's JSON" });
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const content = (page: Page) =>
	page.getByRole('region', { name: 'Template YAML' }).getByRole('textbox');

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

async function open(page: Page): Promise<void> {
	await page.goto('/admin/templates');
	await page.getByRole('link', { name: 'Import egg' }).click();
	await expect(heading(page)).toBeVisible();
}

/** A fixture egg under a name of its own, with anything else a test wants changed. */
function egg(name: string, change: (egg: any) => void = () => {}, fixture = 'teeworlds') {
	const written = JSON.parse(fixtureEgg(fixture));
	written.name = name;
	change(written);
	return JSON.stringify(written);
}

/** The heading of the report. The one over the YAML is the same name with `.yaml`. */
const report = (page: Page, name: string) =>
	page.getByRole('heading', { level: 2, name, exact: true });

async function read(page: Page, text: string, name: string): Promise<void> {
	await pasteBox(page).fill(text);
	await button(page, 'Read egg').click();
	await expect(report(page, name)).toBeVisible(soon);
}

/** The count above its label. */
const count = (page: Page, label: string) =>
	page
		.locator('dl > div')
		.filter({ has: page.getByText(label, { exact: true }) })
		.locator('dd');

test('a pasted egg becomes a report and the YAML, and then a template', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const name = freshName('tee');
	const text = egg(name);
	const { report } = await fleet.post('/admin/templates/import-egg', { egg: text }, 200);
	const of = (outcome: string) => report.filter((item: any) => item.outcome === outcome).length;

	await open(page);
	await expect(page).toHaveTitle('Import egg · Kurogane');
	await expect(page.getByRole('heading', { level: 2, name: 'Choose the egg' })).toBeVisible();
	await expect(button(page, 'Choose file')).toBeVisible();
	await expect(button(page, 'Add template')).toHaveCount(0);
	await check(page);
	await read(page, text, name);

	await expect(page.getByText('From pasted text, format PTDL_v2')).toBeVisible();
	await expect(count(page, 'Converted')).toHaveText(String(of('converted')));
	await expect(count(page, 'Need review')).toHaveText(String(of('review')));
	await expect(count(page, 'Dropped')).toHaveText(String(of('dropped')));
	for (const item of report) {
		await expect(page.getByText(item.detail, { exact: true }).first()).toBeVisible();
	}
	await expect(content(page)).toContainText('schema: kurogane/v1', soon);
	expect(await templateNamed(fleet, name), 'reading an egg stores nothing').toBeUndefined();
	await check(page);

	await button(page, 'Add template').click();

	await expect(page.getByText(`${name} added`)).toBeVisible(soon);
	await expect(page.getByRole('heading', { level: 1, name: 'Templates' })).toBeVisible();
	expect(await templateNamed(fleet, name)).toMatchObject({
		source: 'egg',
		version: 1,
		install_root: false
	});
	expect(problems).toEqual([]);
});

test('an egg can be chosen as a file, and the report names it', async ({ page, fleet }) => {
	const name = freshName('file');
	await open(page);
	const chooser = page.waitForEvent('filechooser');

	await button(page, 'Choose file').click();
	await (
		await chooser
	).setFiles({
		name: 'egg-under-test.json',
		mimeType: 'application/json',
		buffer: Buffer.from(egg(name))
	});

	await expect(report(page, name)).toBeVisible(soon);
	await expect(page.getByText('From egg-under-test.json, format PTDL_v2')).toBeVisible();
	expect(await templateNamed(fleet, name)).toBeUndefined();
});

test('the YAML is changed before the template is added', async ({ page, fleet }) => {
	const name = freshName('edited');
	await open(page);
	await read(page, egg(name), name);
	await expect(content(page)).toContainText('schema: kurogane/v1', soon);
	const { yaml } = await fleet.post('/admin/templates/import-egg', { egg: egg(name) }, 200);

	// The top corner: the middle of the whole document is outside the editor's scrolling box.
	await content(page).click({ position: { x: 20, y: 8 } });
	await page.keyboard.press('ControlOrMeta+a');
	await page.keyboard.insertText(yaml.replace(/^description: .*$/m, 'description: Changed here'));
	await button(page, 'Add template').click();

	await expect(page.getByText(`${name} added`)).toBeVisible(soon);
	expect(await templateNamed(fleet, name)).toMatchObject({ description: 'Changed here' });
});

test('the buttons of the report lead to the script and into the YAML', async ({ page, fleet }) => {
	const name = freshName('tee');
	// A package that the installer image does not hold, so that the report has a row about root.
	const text = egg(name, (written) => {
		written.scripts.installation.script += '\napt install -y make\n';
	});
	await open(page);
	await read(page, text, name);
	await expect(page.getByText(/Not in the installer image: make\./)).toBeVisible();
	await expect(content(page)).toContainText('schema: kurogane/v1', soon);
	const status = page.getByText(/^Ln \d+, Col \d+$/);

	// The rows of the report; the panel beside the YAML has a "View script" of its own.
	const rows = page.getByRole('region', { name, exact: true });

	await rows.getByRole('button', { name: 'View script', exact: true }).click();
	await expect(content(page)).toBeFocused();
	await expect(status).not.toHaveText('Ln 1, Col 1');
	await expect(page.getByRole('dialog')).toHaveCount(0);

	await rows.getByRole('button', { name: 'Show in YAML', exact: true }).first().click();
	await expect(content(page)).toBeFocused();
	expect(await templateNamed(fleet, name)).toBeUndefined();
});

test('a rule that was not understood offers to be edited', async ({ page, fleet }) => {
	const name = freshName('rule');
	const text = egg(name, (written) => {
		written.variables[0].rules = 'required|string|frobnicate:3';
	});
	await open(page);
	await read(page, text, name);
	await expect(page.getByText(/frobnicate/).first()).toBeVisible();

	// M4-NAMES.md and design 21 give this row the button "Edit rule".
	await expect(button(page, 'Edit rule')).toBeVisible();
	await button(page, 'Edit rule').click();

	await expect(content(page)).toBeFocused();
	expect(await templateNamed(fleet, name)).toBeUndefined();
});

/**
 * Keeps back the parts of the app that are asked for from now on. They arrive once `load` is
 * called, or never once `fail` is.
 */
async function holdChunks(page: Page): Promise<{ load: () => void; fail: () => void }> {
	let settle = (_arrives: boolean) => {};
	const held = new Promise<boolean>((resolve) => (settle = resolve));
	await page.route('**/_app/immutable/**', async (route) => {
		if (await held) await route.continue();
		else await route.abort();
	});
	return { load: () => settle(true), fail: () => settle(false) };
}

/** Waits for the editor, wherever in the text it shows. */
async function editorThere(page: Page): Promise<void> {
	await expect(content(page)).toBeVisible(soon);
	await expect(page.getByText('Loading the editor')).toHaveCount(0);
}

/**
 * Reads the egg in the paste box with the editor held back and presses a button of the report
 * meanwhile.
 */
async function pressWhileLoading(page: Page, name: string, label: string) {
	const chunks = await holdChunks(page);
	await button(page, 'Read egg').click();
	await expect(report(page, name)).toBeVisible(soon);
	await expect(page.getByText('Loading the editor')).toBeAttached();
	await page
		.getByRole('region', { name, exact: true })
		.getByRole('button', { name: label, exact: true })
		.click();
	return chunks;
}

/** An egg with a rule the importer does not convert, pasted and not yet read. */
async function pasteUnreadRule(page: Page) {
	const name = freshName('early');
	const text = egg(name, (written) => {
		written.variables[0].rules = 'required|string|frobnicate:3';
	});
	await open(page);
	await page.waitForLoadState('networkidle');
	await pasteBox(page).fill(text);
	return { name, text, variable: JSON.parse(text).variables[0].env_variable as string };
}

/** The line and column, both from 1, of the first `key` at or after the line matching `after`. */
function placeIn(yaml: string, after: RegExp, key: string) {
	const lines = yaml.split('\n');
	const from = lines.findIndex((line) => after.test(line));
	const at = lines.findIndex((line, index) => index >= from && line.trimStart().startsWith(key));
	expect(from, `${after} in the YAML`).toBeGreaterThanOrEqual(0);
	expect(at, `${key} after it`).toBeGreaterThanOrEqual(0);
	return { line: at + 1, column: lines[at].indexOf(key) + 1, text: lines[at] };
}

for (const [what, label, key] of [
	['rule', 'Edit rule', 'rules:'],
	['script', 'View script', 'script:']
]) {
	test(`"${label}" pressed while the editor loads still shows the ${what}`, async ({
		page,
		fleet
	}) => {
		const { name, text, variable } = await pasteUnreadRule(page);
		const { yaml } = await fleet.post('/admin/templates/import-egg', { egg: text }, 200);
		const after = what === 'rule' ? new RegExp(`^\\s*- key: ${variable}$`) : /^install:$/;
		const place = placeIn(yaml, after, key);
		const pane = page.getByRole('region', { name: 'Template YAML' });

		const chunks = await pressWhileLoading(page, name, label);
		chunks.load();
		await editorThere(page);

		// Counted once, not waited for: a message that was shown would be gone again after a while.
		const message = page.getByText('The YAML has no install script that can be read');
		expect(await message.count(), 'the script is there, so nothing says it is not').toBe(0);
		await expect(content(page)).toBeFocused();
		const number = pane
			.locator('.cm-lineNumbers .cm-gutterElement')
			.getByText(String(place.line), { exact: true })
			.filter({ visible: true });
		await expect(number, `line ${place.line} is on screen`).toBeInViewport();
		// The whole key and value are selected; Left puts the caret where the selection starts.
		await page.keyboard.press('ArrowLeft');
		await expect(
			pane.getByText(`Ln ${place.line}, Col ${place.column}`, { exact: true })
		).toBeVisible();
		await expect(pane.locator('.cm-activeLine')).toHaveText(place.text.trimStart());
	});

	test(`"${label}" pressed while the editor loads is dropped once focus has moved on`, async ({
		page,
		fleet: _signedIn
	}) => {
		const { name } = await pasteUnreadRule(page);
		const elsewhere = page.getByRole('link', { name: 'Cancel' });

		const chunks = await pressWhileLoading(page, name, label);
		await elsewhere.focus();
		chunks.load();
		await editorThere(page);

		await expect(elsewhere).toBeFocused();
		await expect(
			page.getByRole('region', { name: 'Template YAML' }).getByText('Ln 1, Col 1', { exact: true })
		).toBeVisible();
		await expect(page.getByRole('dialog')).toHaveCount(0);
		await expect(page.getByText('The YAML has no install script that can be read')).toHaveCount(0);
	});

	test(`"${label}" pressed for an editor that never loads says so once`, async ({
		page,
		fleet: _signedIn
	}) => {
		const { name } = await pasteUnreadRule(page);

		const chunks = await pressWhileLoading(page, name, label);
		chunks.fail();

		const toasts = page
			.getByRole('region', { name: /Notifications/ })
			.getByText('The editor could not be loaded. Reload the page.');
		await expect(toasts).toHaveCount(1, soon);
		await expect(page.getByText('Loading the editor')).toHaveCount(0);
		expect(await toasts.count()).toBe(1);
		await expect(page.getByText('The YAML has no install script that can be read')).toHaveCount(0);
	});
}

test('a refused egg is said under the field it came from', async ({ page, fleet: _signedIn }) => {
	const problems = await watchForProblems(page, [['/api/v1/admin/templates/import-egg', 422]]);
	await open(page);

	await button(page, 'Read egg').click();
	await expect(page.getByText('Paste the egg, or choose its file.')).toBeVisible();
	await expect(pasteBox(page)).toBeFocused();

	await pasteBox(page).fill('{"not": "an egg"}');
	await button(page, 'Read egg').click();

	await expect(pasteBox(page)).toHaveAttribute('aria-invalid', 'true', soon);
	await expect(pasteBox(page)).toHaveAccessibleDescription(/This is not an egg/);
	await check(page);
	await expect(button(page, 'Add template')).toHaveCount(0);
	expect(problems).toEqual([]);
});

test('text from an egg is shown as text', async ({ page, fleet: _signedIn }) => {
	const problems = await watchForProblems(page);
	const name = freshName('<img src=x onerror=alert(1)>');
	const dialogs: string[] = [];
	page.on('dialog', (dialog) => {
		dialogs.push(dialog.message());
		void dialog.dismiss();
	});
	await open(page);

	await read(page, egg(name), name);

	await expect(page.locator('img[src="x"]')).toHaveCount(0);
	await check(page);
	expect(dialogs).toEqual([]);
	expect(problems).toEqual([]);
});

test('leaving with a report asks first', async ({ page, fleet }) => {
	const name = freshName('left');
	await open(page);
	await read(page, egg(name), name);
	const asked = page.getByRole('alertdialog', { name: 'Leave without adding the template?' });

	await page.getByRole('link', { name: 'Cancel' }).click();
	await expect(asked).toBeVisible();
	await check(page);
	await asked.getByRole('button', { name: 'Stay' }).click();
	await expect(report(page, name)).toBeVisible();

	await page.getByRole('link', { name: 'Cancel' }).click();
	await asked.getByRole('button', { name: 'Leave' }).click();

	await expect(page.getByRole('heading', { level: 1, name: 'Templates' })).toBeVisible();
	expect(await templateNamed(fleet, name)).toBeUndefined();
});
