// The Files page as design 05 draws it, against a node whose files the test holds.
import type { Locator, Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	finishAnimations,
	isPhone,
	watchForProblems
} from './support/fixtures';
import { psql } from './support/backend';
import {
	expect,
	openServer,
	problem,
	soon,
	tabUntil,
	test,
	type Fleet,
	type TestServer
} from './support/panel';

const properties = '# Minecraft server properties\nmotd=Friday night survival\nview-distance=12\n';

const editor = (page: Page) => page.getByRole('region', { name: 'Editor' });
const content = (page: Page) => editor(page).getByRole('textbox');
const saveButton = (page: Page) => page.getByRole('button', { name: 'Save file' });
const discardButton = (page: Page) => page.getByRole('button', { name: 'Discard' });
const unsaved = (page: Page) => page.getByText('Unsaved changes');

/** A file or folder in the listing, which opens as a link or a button. */
function entry(page: Page, name: string) {
	// A folder's link says so before its name.
	const named = new RegExp(`^(?:Folder )?${name.replaceAll('.', '\\.')}(?!\\S)`);
	return page.getByRole('link', { name: named }).or(page.getByRole('button', { name: named }));
}

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const dialogButton = (page: Page, name: string) =>
	dialog(page).getByRole('button', { name, exact: true });
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

const row = (page: Page, name: string) =>
	page
		.getByRole('row')
		.or(page.getByRole('listitem'))
		.filter({ has: entry(page, name) });
const checkbox = (page: Page, name: string) => row(page, name).getByRole('checkbox');
/** The "..." button, which is the last one of its row. */
const more = (page: Page, name: string) => row(page, name).getByRole('button').last();

/** Whether a person can see it: a transparent control counts as visible to Playwright. */
const opaque = (target: Locator) =>
	target.evaluate((element) => {
		for (let at: Element | null = element; at; at = at.parentElement) {
			const style = getComputedStyle(at);
			if (Number(style.opacity) === 0 || style.visibility === 'hidden') return false;
		}
		return true;
	});

async function rowAction(page: Page, name: string, action: string): Promise<void> {
	await row(page, name).hover();
	await more(page, name).click();
	await page.getByRole('menuitem', { name: action, exact: true }).click();
}

async function chooseFiles(page: Page, files: Record<string, string>): Promise<void> {
	const chooser = page.waitForEvent('filechooser');
	await button(page, 'Upload').click();
	await (
		await chooser
	).setFiles(
		Object.entries(files).map(([name, text]) => ({
			name,
			mimeType: 'text/plain',
			buffer: Buffer.from(text)
		}))
	);
}

const stored = (server: TestServer, path: string) =>
	server.node.fake.file(server.id, path)?.toString();

async function editProperties(page: Page, server: TestServer): Promise<void> {
	await openFiles(page, server);
	await entry(page, 'server.properties').click();
	await expect(content(page)).toContainText('view-distance=12', soon);
	await append(page, 'white-list=true');
	await expect(unsaved(page)).toBeVisible();
}

/** `ready` is for a page that is never idle, as while an upload is held. */
async function check(page: Page, ready?: typeof finishAnimations): Promise<void> {
	await expectNoSidewaysScrolling(page, ready);
	await expectNoSeriousViolations(page, ready);
}

async function serverWithFiles(fleet: Fleet): Promise<TestServer> {
	const server = await fleet.running();
	server.node.fake.put(server.id, 'server.properties', properties);
	server.node.fake.put(server.id, 'eula.txt', 'eula=true\n');
	server.node.fake.put(server.id, 'plugins/essentials.yml', 'motd: hello\n');
	return server;
}

async function openFiles(page: Page, server: TestServer): Promise<void> {
	await openServer(page, server);
	await page.getByRole('link', { name: 'Files', exact: true }).click();
	await expect(entry(page, 'server.properties')).toBeVisible(soon);
}

async function append(page: Page, text: string): Promise<void> {
	await content(page).click();
	await page.keyboard.press('ControlOrMeta+End');
	await page.keyboard.type(text);
}

test('folders can be browsed', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await expect(page.getByText('server root')).toBeVisible();
	await expect(entry(page, 'eula.txt')).toBeVisible();
	await expect(entry(page, 'essentials.yml')).toHaveCount(0);

	await entry(page, 'plugins').click();

	await expect(entry(page, 'essentials.yml')).toBeVisible(soon);
	await expect(entry(page, 'eula.txt')).toHaveCount(0);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(problems).toEqual([]);
});

test('a file opens in the editor, which works under the security policy', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);

	await entry(page, 'server.properties').click();

	await expect(content(page)).toContainText('motd=Friday night survival', soon);
	await expect(editor(page)).toContainText('server.properties');
	await expect(unsaved(page)).toHaveCount(0);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(problems).toEqual([]);
});

test('an edited file is saved to the node', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await entry(page, 'server.properties').click();
	await expect(content(page)).toContainText('view-distance=12', soon);

	await append(page, 'white-list=true');
	await expect(unsaved(page)).toBeVisible();
	await saveButton(page).click();

	await expect(unsaved(page)).toHaveCount(0, soon);
	expect(server.node.fake.file(server.id, 'server.properties')?.toString()).toBe(
		`${properties}white-list=true`
	);
});

test('discarding brings back what the node holds', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await entry(page, 'server.properties').click();
	await expect(content(page)).toContainText('view-distance=12', soon);
	await append(page, 'white-list=true');

	await discardButton(page).click();

	await expect(unsaved(page)).toHaveCount(0);
	await expect(content(page)).not.toContainText('white-list=true');
	expect(server.node.fake.file(server.id, 'server.properties')?.toString()).toBe(properties);
});

test('the contents of a file are shown as text, never as part of the page', async ({
	page,
	fleet
}) => {
	const server = await serverWithFiles(fleet);
	const hostile = '<img src=x onerror="window.injected = true">';
	server.node.fake.put(server.id, 'hostile.html', hostile);
	await openFiles(page, server);

	await entry(page, 'hostile.html').click();

	await expect(content(page)).toContainText(hostile, soon);
	await expect(page.locator('img[src="x"]')).toHaveCount(0);
	expect(await page.evaluate(() => 'injected' in window)).toBe(false);
});

test('a chosen file is uploaded and listed', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	const chooser = page.waitForEvent('filechooser');
	await page.getByRole('button', { name: 'Upload', exact: true }).click();

	await (
		await chooser
	).setFiles({
		name: 'uploaded.txt',
		mimeType: 'text/plain',
		buffer: Buffer.from('from the browser')
	});

	await expect(entry(page, 'uploaded.txt')).toBeVisible(soon);
	expect(server.node.fake.file(server.id, 'uploaded.txt')?.toString()).toBe('from the browser');
});

test('row controls stay out of the way on a desktop and are always there on touch', async ({
	page,
	fleet
}) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	const box = checkbox(page, 'eula.txt');
	const menu = more(page, 'eula.txt');
	await page.mouse.move(0, 0);

	if (isPhone(page)) {
		await expect.poll(() => opaque(box)).toBe(true);
		await expect.poll(() => opaque(menu)).toBe(true);
		return;
	}
	await expect.poll(() => opaque(box)).toBe(false);
	await expect.poll(() => opaque(menu)).toBe(false);

	await row(page, 'eula.txt').hover();
	await expect.poll(() => opaque(box)).toBe(true);
	await expect.poll(() => opaque(menu)).toBe(true);
	await page.mouse.move(0, 0);
	await expect.poll(() => opaque(box)).toBe(false);

	// Still in the tab order.
	for (const control of [box, menu]) {
		await tabUntil(page, control);
		await expect.poll(() => opaque(control)).toBe(true);
	}

	// While anything is selected, every row shows them.
	await row(page, 'eula.txt').hover();
	await box.click();
	await page.mouse.move(0, 0);
	await box.blur();
	await expect.poll(() => opaque(checkbox(page, 'server.properties'))).toBe(true);
	await expect.poll(() => opaque(more(page, 'server.properties'))).toBe(true);
});

test('a folder is made from the New menu', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await button(page, 'New').click();
	await expect(page.getByRole('menuitem', { name: 'New file' })).toBeVisible();
	await page.getByRole('menuitem', { name: 'New folder' }).click();
	await dialog(page).getByLabel('Name', { exact: true }).fill('backups');
	await check(page);

	await dialogButton(page, 'Create').click();

	await expect(entry(page, 'backups')).toBeVisible(soon);
	await entry(page, 'backups').click();
	await expect(page.getByText('This folder is empty')).toBeVisible(soon);
	await check(page);
});

test('an entry is renamed', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await rowAction(page, 'eula.txt', 'Rename');
	await dialog(page).getByLabel('New name').fill('licence.txt');

	await dialogButton(page, 'Rename').click();

	await expect(entry(page, 'licence.txt')).toBeVisible(soon);
	await expect(entry(page, 'eula.txt')).toHaveCount(0);
	expect(stored(server, 'licence.txt')).toBe('eula=true\n');
});

test('deleting a folder asks once, and can be called off', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await rowAction(page, 'plugins', 'Delete');
	await expect(dialog(page).getByRole('heading', { name: 'Delete plugins?' })).toBeVisible();
	await check(page);
	await dialogButton(page, 'Cancel').click();
	await expect(dialog(page)).toHaveCount(0);
	expect(stored(server, 'plugins/essentials.yml')).toBeDefined();

	await rowAction(page, 'plugins', 'Delete');
	await dialogButton(page, 'Move to trash').click();

	await expect(entry(page, 'plugins')).toHaveCount(0, soon);
	await expect(dialog(page)).toHaveCount(0);
	expect(stored(server, 'plugins/essentials.yml')).toBeUndefined();
});

test('what is deleted can be restored, or deleted for good', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	const remove = async (name: string) => {
		await rowAction(page, name, 'Delete');
		await expect(dialog(page)).toContainText('The trash keeps files for 7 days');
		await dialogButton(page, 'Move to trash').click();
		await expect(entry(page, name)).toHaveCount(0, soon);
	};
	await remove('plugins');
	await remove('eula.txt');

	await button(page, 'Trash').click();
	const list = dialog(page).getByRole('list', { name: 'Deleted files' });
	await expect(list.getByRole('listitem')).toHaveCount(2);
	await check(page);
	server.node.fake.put(server.id, 'eula.txt', 'another');
	await list.getByRole('checkbox', { name: /eula\.txt/ }).click();
	await dialogButton(page, 'Restore').click();
	await expect(dialog(page)).toContainText('nothing is replaced');

	await list.getByRole('checkbox', { name: /plugins/ }).click();
	await dialogButton(page, 'Restore').click();
	await expect(dialog(page)).toContainText('Restored 1 item.');
	expect(stored(server, 'plugins/essentials.yml')).toBeDefined();

	await dialogButton(page, 'Empty trash').click();
	await page.getByRole('alertdialog').getByRole('button', { name: 'Empty trash' }).click();
	await expect(page.getByRole('dialog')).toContainText('The trash is empty.');
	await page.keyboard.press('Escape');

	await rowAction(page, 'server.properties', 'Delete');
	await dialog(page).getByRole('checkbox', { name: 'Delete for good, without the trash' }).click();
	await dialogButton(page, 'Delete for good').click();
	await expect(entry(page, 'server.properties')).toHaveCount(0, soon);
	await button(page, 'Trash').click();
	await expect(dialog(page)).toContainText('The trash is empty.');
});

test('an entry is downloaded from its menu', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	const download = page.waitForEvent('download');

	await rowAction(page, 'eula.txt', 'Download');

	const file = await download;
	expect(file.suggestedFilename()).toBe('eula.txt');
	const chunks: Buffer[] = [];
	for await (const chunk of await file.createReadStream()) chunks.push(chunk as Buffer);
	expect(Buffer.concat(chunks).toString()).toBe('eula=true\n');
});

test('an entry is compressed and the archive appears', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await rowAction(page, 'plugins', 'Compress');
	await dialog(page).getByLabel('Archive name').fill('plugins.zip');

	await dialogButton(page, 'Compress').click();

	await expect(entry(page, 'plugins.zip')).toBeVisible(soon);
});

test('selected entries are counted, cleared and deleted together', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	const select = async () => {
		for (const name of ['plugins', 'eula.txt', 'server.properties']) {
			await row(page, name).hover();
			await checkbox(page, name).click();
		}
		await expect(page.getByText('3 selected')).toBeVisible();
	};
	await select();
	for (const name of ['Move', 'Compress', 'Delete', 'Clear']) {
		await expect(button(page, name)).toBeVisible();
	}
	await check(page);
	await button(page, 'Clear').click();
	await expect(page.getByText('3 selected')).toHaveCount(0);

	await select();
	await button(page, 'Delete').click();
	await dialogButton(page, 'Move to trash').click();

	await expect(entry(page, 'eula.txt')).toHaveCount(0, soon);
	for (const path of ['eula.txt', 'server.properties', 'plugins/essentials.yml']) {
		expect(stored(server, path), path).toBeUndefined();
	}
});

test('uploads that are under way are counted and can all be cancelled', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	server.node.fake.holdUploads = true;

	await chooseFiles(page, { 'one.txt': '1', 'two.txt': '2' });
	await expect(page.getByText('Uploads: 0 of 2 finished')).toBeVisible(soon);
	await check(page, finishAnimations);
	await button(page, 'Cancel all').click();

	await expect(button(page, 'Cancel all')).toHaveCount(0);
	expect(stored(server, 'one.txt')).toBeUndefined();
	expect(stored(server, 'two.txt')).toBeUndefined();
});

test('an upload replaces a file only when told to', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);

	await chooseFiles(page, { 'eula.txt': 'skipped' });
	await expect(dialog(page)).toContainText('Replace the file?', soon);
	await check(page);
	await dialogButton(page, 'Skip').click();
	await expect(dialog(page)).toHaveCount(0);
	expect(stored(server, 'eula.txt')).toBe('eula=true\n');

	await chooseFiles(page, { 'eula.txt': 'replaced' });
	await dialogButton(page, 'Replace').click();
	await expect.poll(() => stored(server, 'eula.txt'), soon).toBe('replaced');

	await chooseFiles(page, { 'eula.txt': 'both', 'server.properties': 'both' });
	await dialogButton(page, 'Replace all 2').click();
	await expect.poll(() => stored(server, 'eula.txt'), soon).toBe('both');
	await expect.poll(() => stored(server, 'server.properties'), soon).toBe('both');
});

test('saving over a file that changed asks what to do', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);
	server.node.fake.put(server.id, 'server.properties', 'changed by the game\n');
	const conflict = async () => {
		await saveButton(page).click();
		await expect(dialog(page)).toContainText('The file changed on disk', soon);
	};

	await conflict();
	await check(page);
	await dialogButton(page, 'Cancel').click();
	await expect(content(page)).toContainText('white-list=true');
	expect(stored(server, 'server.properties')).toBe('changed by the game\n');

	await conflict();
	await dialogButton(page, 'Save anyway').click();
	await expect(unsaved(page)).toHaveCount(0, soon);
	expect(stored(server, 'server.properties')).toBe(`${properties}white-list=true`);

	await append(page, '-again');
	server.node.fake.put(server.id, 'server.properties', 'changed once more\n');
	await conflict();
	await dialogButton(page, 'Reload').click();
	await expect(content(page)).toContainText('changed once more', soon);
	await expect(unsaved(page)).toHaveCount(0);
	expect(stored(server, 'server.properties')).toBe('changed once more\n');
});

const consoleLink = (page: Page) =>
	page.getByRole('navigation', { name: 'Server' }).getByRole('link', { name: 'Console' });
const tab = (page: Page, name: string) =>
	page.getByRole('button', { name: new RegExp(`^Tab ${name.replaceAll('.', '\\.')}`) });
const closeTab = (page: Page, name: string) => button(page, `Close ${name}`);

/** Leaves the Files page by the server menu, which a phone shows only above the list. */
async function leaveFiles(page: Page): Promise<void> {
	if (isPhone(page) && (await button(page, 'Back to the list').isVisible())) {
		await button(page, 'Back to the list').click();
	}
	await consoleLink(page).click();
}

/** Opens a file of the folder shown; a phone goes back to the list for it. */
async function openFile(page: Page, name: string, text: string): Promise<void> {
	if (isPhone(page) && (await button(page, 'Back to the list').isVisible())) {
		await button(page, 'Back to the list').click();
	}
	await entry(page, name).click();
	await expect(content(page)).toContainText(text, soon);
}

test('leaving with unsaved changes is asked about', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);

	// Back to the list loses nothing, so it is not asked about.
	await page.goBack();
	await expect(content(page)).toHaveCount(0);
	await expect(dialog(page)).toHaveCount(0);
	await expect(tab(page, 'server.properties')).toHaveAccessibleName(/unsaved changes/);
	await tab(page, 'server.properties').click();
	await expect(content(page)).toContainText('white-list=true');

	await leaveFiles(page);
	await expect(dialog(page)).toContainText('Leave without saving?');
	await check(page);
	await dialogButton(page, 'Stay').click();
	await expect(tab(page, 'server.properties')).toHaveAccessibleName(/unsaved changes/);
	await expect(page).toHaveURL(/\/files/);

	if (!isPhone(page)) await expect(content(page)).toContainText('white-list=true');
	await leaveFiles(page);
	await dialogButton(page, 'Leave').click();
	await expect(page).not.toHaveURL(/\/files/);
	await expect(tab(page, 'server.properties')).toHaveCount(0);
	expect(stored(server, 'server.properties')).toBe(properties);
});

test('two tabs keep their own unsaved text, and saving one saves only that one', async ({
	page,
	fleet
}) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);
	await openFile(page, 'eula.txt', 'eula=true');
	await expect(unsaved(page).filter({ visible: true })).toHaveCount(0);
	await append(page, 'second-edit');

	await tab(page, 'server.properties').click();
	await expect(content(page)).toContainText('white-list=true');
	await expect(content(page)).not.toContainText('second-edit');
	// The cursor is where it was, and the history is this file's own.
	await content(page).focus();
	// What is typed within half a second is undone as one, unless the cursor moved in between.
	await page.keyboard.press('ArrowLeft');
	await page.keyboard.press('ArrowRight');
	await page.keyboard.type('!');
	await expect(content(page)).toContainText('white-list=true!');
	await page.keyboard.press('ControlOrMeta+z');
	await expect(content(page)).not.toContainText('!');
	await expect(content(page)).toContainText('white-list=true');
	await check(page);
	await saveButton(page).click();

	await expect(tab(page, 'server.properties')).not.toHaveAccessibleName(/unsaved/, soon);
	await expect(tab(page, 'eula.txt')).toHaveAccessibleName(/unsaved changes/);
	expect(stored(server, 'server.properties')).toBe(`${properties}white-list=true`);
	expect(stored(server, 'eula.txt')).toBe('eula=true\n');
	await tab(page, 'eula.txt').click();
	await expect(content(page)).toContainText('second-edit');

	// Saved from its own ETag, so nothing is said to have changed.
	await saveButton(page).click();
	await expect.poll(() => stored(server, 'eula.txt'), soon).toBe('eula=true\nsecond-edit');
	await expect(dialog(page)).toHaveCount(0);
});

test('an inactive unsaved tab is asked about on leaving and on reload', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);
	await openFile(page, 'eula.txt', 'eula=true');

	const asked = page.waitForEvent('dialog');
	await page.evaluate(() => setTimeout(() => location.reload()));
	const question = await asked;
	expect(question.type()).toBe('beforeunload');
	await question.dismiss();

	await leaveFiles(page);
	await expect(dialog(page)).toContainText('server.properties');
	await dialogButton(page, 'Stay').click();
	await expect(tab(page, 'server.properties')).toHaveAccessibleName(/unsaved changes/);
});

test('closing an unsaved tab asks, and another folder keeps the tabs', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);
	await openFile(page, 'eula.txt', 'eula=true');
	if (isPhone(page)) await button(page, 'Back to the list').click();
	await entry(page, 'plugins').click();
	await expect(entry(page, 'essentials.yml')).toBeVisible(soon);
	await expect(tab(page, 'server.properties')).toBeVisible();
	await expect(dialog(page)).toHaveCount(0);

	// A saved file closes at once.
	await closeTab(page, 'eula.txt').click();
	await expect(tab(page, 'eula.txt')).toHaveCount(0);
	await expect(dialog(page)).toHaveCount(0);

	await closeTab(page, 'server.properties').click();
	await expect(dialog(page)).toContainText('Close without saving?');
	await check(page);
	await dialogButton(page, 'Cancel').click();
	await tab(page, 'server.properties').click();
	await expect(content(page)).toContainText('white-list=true');

	await closeTab(page, 'server.properties').click();
	await dialogButton(page, 'Close file').click();
	await expect(tab(page, 'server.properties')).toHaveCount(0);
	await expect(content(page)).toHaveCount(0);
	await expect(page).not.toHaveURL(/file=/);
	// With the last tab gone, focus is on the list and not lost.
	await expect(page.locator('[data-file-list]')).toBeFocused();
	expect(stored(server, 'server.properties')).toBe(properties);
});

test('an open file that is renamed is saved to its new name', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);
	await page.setViewportSize({ width: 1440, height: 900 });
	await rowAction(page, 'server.properties', 'Rename');
	await dialog(page).getByLabel('New name').fill('renamed.properties');
	await dialogButton(page, 'Rename').click();

	await expect(tab(page, 'renamed.properties')).toHaveAccessibleName(/unsaved changes/, soon);
	await expect(content(page)).toContainText('white-list=true');
	await saveButton(page).click();

	await expect
		.poll(() => stored(server, 'renamed.properties'), soon)
		.toBe(`${properties}white-list=true`);
	expect(stored(server, 'server.properties')).toBeUndefined();
});

test('a deleted file with unsaved text is not written back without asking', async ({
	page,
	fleet
}) => {
	const server = await serverWithFiles(fleet);
	await editProperties(page, server);
	await page.setViewportSize({ width: 1440, height: 900 });
	await rowAction(page, 'server.properties', 'Delete');
	await dialogButton(page, 'Move to trash').click();
	await expect(entry(page, 'server.properties')).toHaveCount(0, soon);

	await expect(page.getByText('Deleted on the server')).toBeVisible();
	await saveButton(page).click();
	await expect(dialog(page)).toContainText('The file changed on disk');
	await dialogButton(page, 'Cancel').click();
	expect(stored(server, 'server.properties')).toBeUndefined();
});

test('no more than ten files are open at once', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	const names = Array.from({ length: 11 }, (_, at) => `file-${at + 1}.txt`);
	for (const name of names) server.node.fake.put(server.id, name, `text of ${name}`);
	await openFiles(page, server);
	for (const name of names.slice(0, 10)) await openFile(page, name, `text of ${name}`);
	if (isPhone(page)) await button(page, 'Back to the list').click();

	await entry(page, 'file-11.txt').click();

	await expect(page.getByText('10 files are open, the most at once.')).toBeVisible();
	await expect(tab(page, 'file-11.txt')).toHaveCount(0);
	await expect(page).not.toHaveURL(/file-11/);
	await check(page);
});

test('the search within a file opens from a button', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await openFile(page, 'server.properties', 'view-distance=12');

	await button(page, 'Find in file').click();

	const field = editor(page).getByRole('textbox', { name: 'Find' });
	await expect(field).toBeFocused();
	await check(page);
});

const treeItem = (page: Page, name: string) =>
	page.getByRole('tree').getByRole('treeitem', { name, exact: true });

test('the tree opens folders and files, with the mouse and the keyboard', async ({
	page,
	fleet
}) => {
	test.skip(isPhone(page), 'a phone has no tree');
	const problems = await watchForProblems(page);
	const server = await serverWithFiles(fleet);
	server.node.fake.put(server.id, 'plugins/dynmap/config.yml', 'port: 8123\n');
	await openFiles(page, server);
	const plugins = treeItem(page, 'plugins');
	await expect(plugins).toHaveAttribute('aria-expanded', 'false');
	await expect(treeItem(page, 'essentials.yml')).toHaveCount(0);

	await plugins.click();
	await expect(plugins).toHaveAttribute('aria-expanded', 'true');
	await treeItem(page, 'essentials.yml').click();
	await expect(content(page)).toContainText('motd: hello', soon);
	await expect(treeItem(page, 'essentials.yml')).toHaveAttribute('aria-selected', 'true');
	await expect(tab(page, 'essentials.yml')).toBeVisible();
	await check(page);

	await plugins.focus();
	await page.keyboard.press('ArrowLeft');
	await expect(plugins).toHaveAttribute('aria-expanded', 'false');
	await page.keyboard.press('ArrowRight');
	await expect(plugins).toHaveAttribute('aria-expanded', 'true');
	await expect(treeItem(page, 'dynmap')).toBeVisible(soon);
	await page.keyboard.press('ArrowRight');
	await expect(treeItem(page, 'dynmap')).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(treeItem(page, 'config.yml')).toBeVisible(soon);
	await page.keyboard.press('ArrowDown');
	await expect(treeItem(page, 'config.yml')).toBeFocused();
	await page.keyboard.press('Enter');
	await expect(content(page)).toContainText('port: 8123', soon);

	await treeItem(page, 'config.yml').focus();
	await page.keyboard.press('ArrowLeft');
	await expect(treeItem(page, 'dynmap')).toBeFocused();
	await page.keyboard.press('Home');
	await expect(plugins).toBeFocused();
	await page.keyboard.press('End');
	await expect(treeItem(page, 'server.properties')).toBeFocused();
	await page.keyboard.press('ArrowUp');
	await expect(treeItem(page, 'eula.txt')).toBeFocused();
	// One stop in the tab order for the whole tree.
	await expect(page.getByRole('tree').locator('[tabindex="0"]')).toHaveCount(1);
	expect(problems).toEqual([]);
});

for (const [name, data, state] of [
	['large.log', Buffer.alloc(2 * 1024 * 1024 + 1, 'a'), 'Too large to edit here'],
	['level.dat', Buffer.from([0, 159, 146, 150, 0, 255]), 'Not a text file']
] as const) {
	test(`a file that cannot be edited says why: ${state}`, async ({ page, fleet }) => {
		const server = await serverWithFiles(fleet);
		server.node.fake.put(server.id, name, data);
		await openFiles(page, server);

		await entry(page, name).click();

		await expect(page.getByText(state)).toBeVisible(soon);
		await expect(
			button(page, 'Download').or(page.getByRole('link', { name: 'Download', exact: true }))
		).toBeVisible();
		await expect(saveButton(page)).toHaveCount(0);
		await check(page);
	});
}

test('a listing that fails can be tried again', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	server.node.fake.failListings = true;
	await openServer(page, server);
	await page.getByRole('link', { name: 'Files', exact: true }).click();
	await expect(page.getByText('Could not list this folder')).toBeVisible(soon);
	await check(page);

	server.node.fake.failListings = false;
	await button(page, 'Retry').click();

	await expect(entry(page, 'eula.txt')).toBeVisible(soon);
});

test('an offline node is said, and nothing is offered', async ({ page, fleet }) => {
	test.setTimeout(90_000);
	const server = await serverWithFiles(fleet);
	await openServer(page, server);
	server.node.fake.disconnect();

	await page.getByRole('link', { name: 'Files', exact: true }).click();

	await expect(page.getByText('The node is offline')).toBeVisible({ timeout: 45_000 });
	await expect(button(page, 'Upload')).toHaveCount(0);
	await expect(button(page, 'New')).toHaveCount(0);
	await expect(page.getByRole('link', { name: 'SFTP details', exact: true })).toBeVisible();
	await check(page);
});

test('during an install files can be read and not changed', async ({ page, fleet }) => {
	const node = await fleet.node();
	node.fake.holdInstalls = true;
	const server = await fleet.create(node);
	await fleet.state(server, 'installing');
	node.fake.put(server.id, 'server.properties', properties);
	await openFiles(page, server);

	await expect(page.getByText('The server is being installed')).toBeVisible();
	await expect(button(page, 'Upload')).toHaveCount(0);
	await expect(button(page, 'New')).toHaveCount(0);
	await check(page);
	await entry(page, 'server.properties').click();
	await expect(content(page)).toContainText('view-distance=12', soon);
	await expect(saveButton(page)).toHaveCount(0);
});

test('someone who may only read is offered no changes', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	const member = fleet.user();
	psql(
		fleet.panel.databaseUrl,
		`INSERT INTO server_members (server_id, user_id, permissions)
		SELECT '${server.id}', id, '{files.read}' FROM users WHERE username = '${member}'`
	);
	await fleet.signIn(member);
	await openFiles(page, server);

	await expect(page.getByText('Read only').first()).toBeVisible();
	for (const name of ['Upload', 'New']) {
		await expect(button(page, name)).toHaveCount(0);
	}
	const menu = page.getByRole('navigation', { name: 'Server' });
	await expect(menu.getByRole('link', { name: 'Files', exact: true })).toBeVisible();
	await expect(menu.getByRole('link', { name: 'SFTP', exact: true })).toHaveCount(0);
	await expect(page.getByRole('link', { name: 'SFTP details', exact: true })).toHaveCount(0);
	await expect(page.getByRole('checkbox')).toHaveCount(0);
	await check(page);
	await entry(page, 'server.properties').click();
	await expect(content(page)).toContainText('view-distance=12', soon);
	await expect(saveButton(page)).toHaveCount(0);
	await content(page).click();
	await page.keyboard.type('nope');
	await expect(content(page)).not.toContainText('nope');
	await check(page);
});

/** A folder in the picker of Move and Extract. */
const folder = (page: Page, name: string) =>
	dialog(page)
		.getByRole('group', { name: /^Folders in/ })
		.getByRole('button', { name: new RegExp(`^${name}(?!\\S)`) });

test('a file is moved to a folder picked from the list', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await rowAction(page, 'eula.txt', 'Move');
	await expect(dialog(page).getByRole('heading', { name: 'Move' })).toBeVisible();
	await expect(dialog(page)).toContainText('server root');
	await expect(folder(page, 'plugins')).toBeVisible(soon);
	// Folders only.
	await expect(folder(page, 'server.properties')).toHaveCount(0);
	await expect(dialog(page)).toContainText('It is already here.');
	await expect(dialogButton(page, 'Move')).toBeDisabled();
	await check(page);

	await folder(page, 'plugins').click();
	await expect(dialog(page)).toContainText('No folders in here.', soon);
	await check(page);
	await dialogButton(page, 'Move').click();

	await expect(dialog(page)).toHaveCount(0, soon);
	await expect(entry(page, 'eula.txt')).toHaveCount(0, soon);
	expect(stored(server, 'plugins/eula.txt')).toBe('eula=true\n');
	expect(stored(server, 'eula.txt')).toBeUndefined();
});

test('a folder being moved cannot be picked', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);

	await rowAction(page, 'plugins', 'Move');

	await expect(folder(page, 'plugins')).toBeDisabled(soon);
	await expect(folder(page, 'plugins')).toContainText('Being moved');
	await check(page);
});

test('a new folder can be made on the way', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	await rowAction(page, 'eula.txt', 'Move');
	await dialogButton(page, 'New folder').click();
	const name = dialog(page).getByLabel('New folder name');
	await dialogButton(page, 'Back').click();
	await expect(name).toHaveCount(0);

	await dialogButton(page, 'New folder').click();
	await name.fill('plugins');
	await dialogButton(page, 'Create').click();
	await expect(dialog(page)).toContainText('is already there.', soon);
	await check(page);
	await name.fill('archive');
	await dialogButton(page, 'Create').click();
	await expect(dialog(page)).toContainText('No folders in here.', soon);
	await dialogButton(page, 'Move').click();

	await expect.poll(() => stored(server, 'archive/eula.txt'), soon).toBe('eula=true\n');
});

test('a move that cannot be made says why', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	server.node.fake.put(server.id, 'plugins/eula.txt', 'another');
	await openFiles(page, server);
	await rowAction(page, 'eula.txt', 'Move');
	await folder(page, 'plugins').click();

	await dialogButton(page, 'Move').click();
	await expect(dialog(page).getByRole('alert')).toContainText(
		'Something named eula.txt is already there.',
		soon
	);
	await check(page);
	expect(stored(server, 'plugins/eula.txt')).toBe('another');
	await dialogButton(page, 'Cancel').click();

	server.node.fake.refuseRenames = true;
	await rowAction(page, 'plugins', 'Move');
	await dialogButton(page, 'New folder').click();
	await dialog(page).getByLabel('New folder name').fill('elsewhere');
	await dialogButton(page, 'Create').click();
	await expect(dialog(page)).toContainText('No folders in here.', soon);
	await dialogButton(page, 'Move').click();
	await expect(dialog(page).getByRole('alert')).toContainText(
		'A directory cannot be moved into itself.',
		soon
	);
	expect(stored(server, 'plugins/essentials.yml')).toBeDefined();
});

test('selected entries are moved together', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	for (const name of ['eula.txt', 'server.properties']) {
		await row(page, name).hover();
		await checkbox(page, name).click();
	}
	await button(page, 'Move').click();
	await folder(page, 'plugins').click();

	await dialogButton(page, 'Move').click();

	await expect.poll(() => stored(server, 'plugins/server.properties'), soon).toBe(properties);
	await expect.poll(() => stored(server, 'plugins/eula.txt'), soon).toBe('eula=true\n');
});

test('an archive is extracted into the picked folder', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	server.node.fake.put(server.id, 'pack.zip', 'an archive');
	await openFiles(page, server);
	await rowAction(page, 'pack.zip', 'Extract');
	await expect(dialog(page).getByRole('heading', { name: 'Extract' })).toBeVisible();
	await expect(folder(page, 'plugins')).toBeVisible(soon);
	await check(page);
	await folder(page, 'plugins').click();
	await expect(dialog(page)).toContainText('No folders in here.', soon);

	await dialogButton(page, 'Extract').click();

	await expect.poll(() => stored(server, 'plugins/unpacked.txt'), soon).toBe('unpacked');
	await expect(dialog(page)).toHaveCount(0);
});

test('the picker offers to try a failed listing again', async ({ page, fleet }) => {
	const server = await serverWithFiles(fleet);
	await openFiles(page, server);
	server.node.fake.failListings = true;
	await rowAction(page, 'eula.txt', 'Move');
	await expect(dialogButton(page, 'Retry')).toBeVisible(soon);
	await expect(dialogButton(page, 'Move')).toBeDisabled();
	await check(page);

	server.node.fake.failListings = false;
	await dialogButton(page, 'Retry').click();

	await expect(folder(page, 'plugins')).toBeVisible(soon);
});

const jobReads = '**/api/v1/jobs/*';

/** Starts an archive job whose state the browser is told by `answer`, and counts the reads. */
async function compressWithJobReads(page: Page, fleet: Fleet, status: number, code: string) {
	const server = await serverWithFiles(fleet);
	const reads = { count: 0, fail: true, at: [] as number[] };
	await page.route(jobReads, (route) => {
		reads.count += 1;
		// Not Date.now(): under WSL the wall clock steps back by seconds.
		reads.at.push(performance.now());
		return reads.fail ? route.fulfill(problem(status, code)) : route.continue();
	});
	await openFiles(page, server);
	await rowAction(page, 'plugins', 'Compress');
	await dialog(page).getByLabel('Archive name').fill('plugins.zip');
	await dialogButton(page, 'Compress').click();
	return reads;
}

for (const [status, code] of [
	[404, 'not_found'],
	[403, 'forbidden']
] as const) {
	test(`a job whose read answers ${status} is not asked about again`, async ({ page, fleet }) => {
		const reads = await compressWithJobReads(page, fleet, status, code);

		await expect(page.getByText('The job can no longer be read.')).toBeVisible(soon);
		await check(page);
		// Longer than the second it would wait before asking again.
		await page.waitForTimeout(4000);

		expect(reads.count).toBe(1);
		await expect(button(page, 'Try again')).toHaveCount(0);
	});
}

test('a job that cannot be read five times in a row can be tried again', async ({
	page,
	fleet
}) => {
	// The waits between the reads are 1, 2, 4 and 8 seconds.
	test.setTimeout(90_000);
	const reads = await compressWithJobReads(page, fleet, 500, 'internal_error');

	await expect(page.getByText("Could not read the job's state")).toBeVisible({ timeout: 40_000 });

	expect(reads.count).toBe(5);
	const waits = reads.at.slice(1).map((at, n) => at - reads.at[n]);
	for (const [n, seconds] of [1, 2, 4, 8].entries()) {
		// A timer is never early, but the two ends are each seen a little late.
		expect(waits[n], `wait ${n + 1} of ${waits}`).toBeGreaterThan(seconds * 1000 - 100);
	}
	await check(page);
	await page.waitForTimeout(4000);
	expect(reads.count, 'it went on asking').toBe(5);

	reads.fail = false;
	await button(page, 'Try again').click();

	await expect.poll(() => reads.count).toBeGreaterThan(5);
	await expect(page.getByText("Could not read the job's state")).toHaveCount(0, soon);
});
