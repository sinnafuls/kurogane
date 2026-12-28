// Importing an egg, as design 21 draws it: choose, read the report, change the YAML, add.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	watchForProblems
} from './support/fixtures';
import { expect, soon, test } from './support/panel';
import { fixtureEgg, templateNamed } from './support/templates';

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
	await open(page);
	await read(page, egg(name), name);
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

/** Keeps back the parts of the app that are asked for from now on, until the result is called. */
async function holdChunks(page: Page): Promise<() => void> {
	let release = () => {};
	const held = new Promise<void>((resolve) => (release = resolve));
	await page.route('**/_app/immutable/**', async (route) => {
		await held;
		await route.continue();
	});
	return release;
}

/**
 * Reads the egg in the paste box with the editor held back, presses a button of the report
 * meanwhile, and lets the editor load. A button that cannot be pressed yet is pressed once the
 * editor is there.
 */
async function pressEarly(page: Page, name: string, label: string): Promise<void> {
	const release = await holdChunks(page);
	await button(page, 'Read egg').click();
	await expect(report(page, name)).toBeVisible(soon);
	await expect(page.getByText('Loading the editor')).toBeAttached();
	const pressed = page
		.getByRole('region', { name, exact: true })
		.getByRole('button', { name: label, exact: true });
	const could = (await pressed.count()) > 0 && (await pressed.isEnabled());
	if (could) await pressed.click();
	release();
	await expect(content(page)).toContainText('schema: kurogane/v1', soon);
	if (!could) await pressed.click();
}

for (const [what, label] of [
	['rule', 'Edit rule'],
	['script', 'View script']
]) {
	test(`"${label}" pressed while the editor loads still shows the ${what}`, async ({
		page,
		fleet: _signedIn
	}) => {
		const name = freshName('early');
		const text = egg(name, (written) => {
			written.variables[0].rules = 'required|string|frobnicate:3';
		});
		await open(page);
		await page.waitForLoadState('networkidle');
		await pasteBox(page).fill(text);

		await pressEarly(page, name, label);

		// Counted once, not waited for: a message that was shown would be gone again after a while.
		const message = page.getByText('The YAML has no install script that can be read');
		expect(await message.count(), 'the script is there, so nothing says it is not').toBe(0);
		await expect(content(page)).toBeFocused();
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
