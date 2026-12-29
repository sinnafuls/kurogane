// The template editor: new, edit, copy, read-only, root and two admins saving at once.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	watchForProblems
} from './support/fixtures';
import { expect, soon, type Fleet } from './support/panel';
import { addTemplate, saveTemplate, templateNamed, templateYaml, test } from './support/templates';

const yamlPane = (page: Page) => page.getByRole('region', { name: 'Template YAML' });
const content = (page: Page) => yamlPane(page).getByRole('textbox');
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const rootSwitch = (page: Page) =>
	page.getByRole('switch', { name: 'Run the install script as root' });
const rootDialog = (page: Page) =>
	page.getByRole('dialog', { name: 'Run the install script as root?' });
const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name });

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

async function write(page: Page, yaml: string): Promise<void> {
	await content(page).click();
	await page.keyboard.press('ControlOrMeta+a');
	await page.keyboard.insertText(yaml);
}

async function openEditor(page: Page, template: { id: string; name: string }): Promise<void> {
	await page.goto(`/admin/templates/${template.id}`);
	await expect(heading(page, template.name)).toBeVisible();
	await expect(content(page)).toContainText('schema: kurogane/v1', soon);
}

async function added(page: Page, fleet: Fleet, text: Parameters<typeof templateYaml>[1] = {}) {
	const template = await addTemplate(fleet, templateYaml(freshName('game'), text));
	await openEditor(page, template);
	return template;
}

const stored = async (fleet: Fleet, id: string) => fleet.get(`/admin/templates/${id}`);

test('a new template starts as one the panel accepts', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	await page.goto('/admin/templates');
	await page.getByRole('link', { name: 'New template' }).click();
	await expect(heading(page, 'New template')).toBeVisible();
	await expect(page).toHaveTitle('New template · Kurogane');
	await expect(content(page)).toContainText('name: My game', soon);
	await check(page);

	await button(page, 'Create template').click();

	await expect(page.getByText('My game created')).toBeVisible(soon);
	await expect(heading(page, 'Templates')).toBeVisible();
	expect(await templateNamed(fleet, 'My game')).toMatchObject({ source: 'custom', version: 1 });
	expect(problems).toEqual([]);
});

test('a saved change is the next version, at its own address', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const template = await added(page, fleet);
	await expect(page).toHaveTitle('Edit template · Kurogane');
	await expect(button(page, 'Save as version 2')).toBeDisabled();
	await check(page);

	await write(page, templateYaml(template.name, { description: 'Changed by the test' }));
	await expect(page.getByText('Unsaved changes')).toBeVisible();
	await button(page, 'Save as version 2').click();

	await expect(page.getByText('Saved as version 2')).toBeVisible(soon);
	await expect(button(page, 'Save as version 3')).toBeDisabled();
	await expect(page.getByText('Unsaved changes')).toHaveCount(0);
	const latest = await templateNamed(fleet, template.name);
	expect(latest).toMatchObject({ version: 2, description: 'Changed by the test' });
	await expect(page).toHaveURL((url) => url.pathname === `/admin/templates/${latest.id}`);
	expect((await stored(fleet, template.id)).template.description).toBe('A game for tests');
	expect(problems).toEqual([]);
});

test('a mistake in the YAML is named with its line and nothing is saved', async ({
	page,
	fleet
}) => {
	const template = await addTemplate(fleet, templateYaml(freshName('game')));
	const problems = await watchForProblems(page, [[`/api/v1/admin/templates/${template.id}`, 422]]);
	await openEditor(page, template);
	const broken = templateYaml(template.name).replace('symbol: Tg', 'symbol: [Tg');

	await write(page, broken);
	await button(page, 'Save as version 2').click();

	const alert = yamlPane(page).getByRole('alert');
	await expect(alert).toContainText(/line \d+/, soon);
	await expect(alert.getByRole('button', { name: /^Go to line \d+$/ })).toBeVisible();
	await check(page);
	await alert.getByRole('button', { name: /^Go to line \d+$/ }).click();
	await expect(content(page)).toBeFocused();
	expect((await templateNamed(fleet, template.name)).version).toBe(1);
	expect(problems).toEqual([]);
});

test('leaving with changes asks first', async ({ page, fleet }) => {
	const template = await added(page, fleet);
	await write(page, templateYaml(template.name, { description: 'Not saved' }));
	const asked = page.getByRole('alertdialog', { name: 'Leave without saving?' });

	await page.getByRole('link', { name: 'Cancel' }).click();
	await expect(asked).toBeVisible();
	await check(page);
	await asked.getByRole('button', { name: 'Stay' }).click();
	await expect(content(page)).toContainText('Not saved');

	await page.getByRole('link', { name: 'Cancel' }).click();
	await asked.getByRole('button', { name: 'Leave' }).click();

	await expect(heading(page, 'Templates')).toBeVisible();
	expect((await templateNamed(fleet, template.name)).version).toBe(1);
});

test('a version saved meanwhile is not overwritten unasked', async ({ page, fleet }) => {
	const template = await addTemplate(fleet, templateYaml(freshName('game')));
	await openEditor(page, template);
	await write(page, templateYaml(template.name, { description: 'Mine' }));
	await saveTemplate(
		page,
		fleet,
		template.id,
		templateYaml(template.name, { description: 'Theirs' })
	);

	await button(page, 'Save as version 2').click();

	await expect(page.getByText('Version 2 was saved while you were editing')).toBeVisible(soon);
	await expect(button(page, 'Open version 2')).toBeVisible();
	expect((await templateNamed(fleet, template.name)).description).toBe('Theirs');
	await expect(content(page)).toContainText('Mine');
	await check(page);
	await button(page, 'Save mine as version 3').click();

	await expect(page.getByText('Saved as version 3')).toBeVisible(soon);
	expect(await templateNamed(fleet, template.name)).toMatchObject({
		version: 3,
		description: 'Mine'
	});
});

test('the version saved meanwhile can be opened instead', async ({ page, fleet }) => {
	const template = await addTemplate(fleet, templateYaml(freshName('game')));
	await openEditor(page, template);
	await write(page, templateYaml(template.name, { description: 'Mine' }));
	await saveTemplate(
		page,
		fleet,
		template.id,
		templateYaml(template.name, { description: 'Theirs' })
	);
	await button(page, 'Save as version 2').click();

	await button(page, 'Open version 2').click();

	await expect(content(page)).toContainText('Theirs', soon);
	await expect(button(page, 'Save as version 3')).toBeDisabled();
});

test('an older version can only be read', async ({ page, fleet }) => {
	const template = await addTemplate(fleet, templateYaml(freshName('game')));
	await saveTemplate(
		page,
		fleet,
		template.id,
		templateYaml(template.name, { description: 'Newer' })
	);

	await openEditor(page, template);

	await expect(page.getByText('This is version 1, and version 2 is the latest')).toBeVisible();
	await expect(yamlPane(page).getByText('Read only')).toBeVisible();
	await expect(page.getByRole('button', { name: /^Save/ })).toHaveCount(0);
	await expect(page.getByRole('link', { name: 'Back', exact: true })).toBeVisible();
	await expect(rootSwitch(page)).toBeDisabled();
	await check(page);
	await button(page, 'Open version 2').click();
	await expect(content(page)).toContainText('Newer', soon);
	await expect(button(page, 'Save as version 3')).toBeVisible();
});

test('a built-in template is read and copied, not changed', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	await page.goto('/admin/templates');
	await page.getByRole('link', { name: 'View Minecraft (Paper)', exact: true }).click();
	await expect(heading(page, 'Minecraft (Paper)')).toBeVisible();
	await expect(page.getByText('Built-in templates cannot be changed')).toBeVisible();
	await expect(yamlPane(page).getByText('Read only')).toBeVisible();
	await expect(page.getByRole('button', { name: /^Save/ })).toHaveCount(0);
	await expect(rootSwitch(page)).toBeDisabled();
	await check(page);

	await page.getByRole('link', { name: 'Copy as new template' }).click();

	await expect(heading(page, 'New template')).toBeVisible();
	await expect(content(page)).toContainText('Minecraft (Paper) copy', soon);
	await check(page);
	await button(page, 'Create template').click();
	await expect(page.getByText('Minecraft (Paper) copy created')).toBeVisible(soon);
	expect(await templateNamed(fleet, 'Minecraft (Paper) copy')).toMatchObject({
		source: 'custom',
		version: 1
	});
	expect(problems).toEqual([]);
});

test('root is allowed only by typing the word', async ({ page, fleet }) => {
	const template = await added(page, fleet);
	await expect(rootSwitch(page)).not.toBeChecked();
	const word = rootDialog(page).getByLabel('Type root to confirm');

	await rootSwitch(page).click();
	await expect(rootDialog(page)).toBeVisible();
	await check(page);
	await word.fill('yes');
	await rootDialog(page).getByRole('button', { name: 'Allow root' }).click();
	await expect(rootDialog(page).getByText('Type root to allow it.')).toBeVisible();
	await rootDialog(page).getByRole('button', { name: 'Cancel' }).click();
	await expect(rootSwitch(page)).not.toBeChecked();
	await expect(page.getByText('Unsaved changes')).toHaveCount(0);

	await rootSwitch(page).click();
	await word.fill('root');
	await rootDialog(page).getByRole('button', { name: 'Allow root' }).click();
	await expect(rootSwitch(page)).toBeChecked();
	await expect(content(page)).toContainText('root: true');
	await button(page, 'Save as version 2').click();

	await expect(page.getByText('Saved as version 2')).toBeVisible(soon);
	expect((await templateNamed(fleet, template.name)).install_root).toBe(true);
});

test('root written into the YAML is asked about before it is saved', async ({ page, fleet }) => {
	const template = await added(page, fleet);
	await write(page, templateYaml(template.name, { root: true }));
	await expect(rootSwitch(page)).toBeChecked();

	await button(page, 'Save as version 2').click();
	await expect(rootDialog(page)).toBeVisible();
	await rootDialog(page).getByRole('button', { name: 'Cancel' }).click();
	expect((await templateNamed(fleet, template.name)).version).toBe(1);

	await button(page, 'Save as version 2').click();
	await rootDialog(page).getByLabel('Type root to confirm').fill('root');
	await rootDialog(page).getByRole('button', { name: 'Allow root and save' }).click();

	await expect(page.getByText('Saved as version 2')).toBeVisible(soon);
	expect(await templateNamed(fleet, template.name)).toMatchObject({
		version: 2,
		install_root: true
	});
});

test('a template that is not there says so', async ({ page, fleet }) => {
	await page.goto('/admin/templates/01890000-0000-7000-8000-000000000000');

	await expect(page.getByRole('heading', { name: 'No such template' })).toBeVisible();
	await check(page);
	await page.getByRole('link', { name: 'Back to templates' }).click();
	await expect(heading(page, 'Templates')).toBeVisible();
});
