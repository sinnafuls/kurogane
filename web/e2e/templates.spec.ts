// The Templates list as design 20 draws it, and who gets to see the template pages at all.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	isPhone,
	notFoundHeading,
	openMenuButton,
	watchForProblems
} from './support/fixtures';
import { expect, listEntry, soon } from './support/panel';
import {
	addTemplate,
	saveTemplate,
	signInAsMember,
	templateNamed,
	templateYaml,
	test
} from './support/templates';

const paper = 'Minecraft (Paper)';
/** The built-in itself, not a copy whose name starts the same. */
const builtIn = (page: Page) =>
	listEntry(page, paper).filter({
		has: page.getByRole('link', { name: `View ${paper}`, exact: true })
	});

const filter = (page: Page) =>
	page
		.getByRole('searchbox', { name: 'Filter templates' })
		.or(page.getByRole('textbox', { name: 'Filter templates' }));
const source = (page: Page, name: string) =>
	page.getByRole('group', { name: 'Filter by source' }).getByRole('button', { name, exact: true });
const more = (page: Page, name: string) =>
	page.getByRole('button', { name: `More for ${name}`, exact: true });

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

async function openList(page: Page): Promise<void> {
	await page.goto('/admin/templates');
	await expect(page.getByRole('heading', { level: 1, name: 'Templates' })).toBeVisible();
	await expect(builtIn(page)).toBeVisible();
}

test('the list shows each template with its source, version and servers', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const written = freshName('written');
	const imported = freshName('imported');
	const own = await addTemplate(fleet, templateYaml(written));
	await addTemplate(fleet, templateYaml(imported), 'egg');
	await fleet.running(undefined, own.id);
	await saveTemplate(page, fleet, own.id, templateYaml(written, { description: 'Newer' }));

	await openList(page);

	await expect(page).toHaveTitle('Templates · Kurogane');
	const { items } = await fleet.get('/admin/templates?limit=100');
	await expect(
		page.getByText(`${items.length} templates. Each one describes how to install and run a game.`)
	).toBeVisible();
	await expect(listEntry(page, written)).toContainText('Custom');
	await expect(listEntry(page, written)).toContainText('v2');
	// M4-NAMES.md words this "1 outdated"; the page says it in full.
	await expect(listEntry(page, written)).toContainText('1 on an older version');
	await expect(listEntry(page, imported)).toContainText('Imported egg');
	await expect(listEntry(page, imported)).toContainText('v1');
	await expect(listEntry(page, imported)).toContainText('tiny-game');
	await expect(builtIn(page)).toContainText('Built in');
	await expect(page.getByRole('link', { name: `Edit ${written}`, exact: true })).toBeVisible();
	await expect(page.getByRole('link', { name: `View ${paper}`, exact: true })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Import egg' })).toBeVisible();
	await expect(page.getByRole('link', { name: 'New template' })).toBeVisible();
	if (!isPhone(page)) {
		for (const name of ['Template', 'Supports', 'Servers', 'Version']) {
			await expect(page.getByRole('columnheader', { name, exact: true })).toBeVisible();
		}
	}
	await check(page);
	expect(problems).toEqual([]);
});

test('the list is filtered by text and by source', async ({ page, fleet }) => {
	const written = freshName('written');
	const imported = freshName('imported');
	await addTemplate(fleet, templateYaml(written));
	await addTemplate(fleet, templateYaml(imported), 'egg');
	await openList(page);
	await expect(source(page, 'All')).toHaveAttribute('aria-pressed', 'true');

	await source(page, 'Imported').click();
	await expect(source(page, 'Imported')).toHaveAttribute('aria-pressed', 'true');
	await expect(listEntry(page, imported)).toBeVisible();
	await expect(listEntry(page, written)).toHaveCount(0);
	await expect(builtIn(page)).toHaveCount(0);

	await source(page, 'Built in').click();
	await expect(builtIn(page)).toBeVisible();
	await expect(listEntry(page, imported)).toHaveCount(0);

	await source(page, 'Custom').click();
	await expect(listEntry(page, written)).toBeVisible();
	await expect(builtIn(page)).toHaveCount(0);

	await source(page, 'All').click();
	await filter(page).fill(imported.toUpperCase());
	await expect(listEntry(page, imported)).toBeVisible();
	await expect(listEntry(page, written)).toHaveCount(0);

	await filter(page).fill('nothing is called this');
	await expect(page.getByRole('heading', { name: 'No templates match' })).toBeVisible();
	await check(page);
	await page.getByRole('button', { name: 'Clear filters' }).click();
	await expect(listEntry(page, written)).toBeVisible();
	await expect(filter(page)).toHaveValue('');
});

test('a template is deleted only after being asked', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const name = freshName('gone');
	await addTemplate(fleet, templateYaml(name));
	await openList(page);
	const asked = page.getByRole('alertdialog', { name: `Delete ${name}?` });

	await more(page, name).click();
	await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
	await expect(asked).toBeVisible();
	await check(page);
	await asked.getByRole('button', { name: 'Cancel' }).click();
	await expect(asked).toHaveCount(0);
	expect(await templateNamed(fleet, name)).toBeDefined();

	await more(page, name).click();
	await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();
	await asked.getByRole('button', { name: 'Delete template' }).click();

	await expect(listEntry(page, name)).toHaveCount(0);
	expect(await templateNamed(fleet, name)).toBeUndefined();
	expect(problems).toEqual([]);
});

test('a template that a server uses cannot be deleted', async ({ page, fleet }) => {
	const name = freshName('used');
	const template = await addTemplate(fleet, templateYaml(name));
	await fleet.running(undefined, template.id);
	await openList(page);

	await more(page, name).click();
	await page.getByRole('menuitem', { name: 'Delete', exact: true }).click();

	const asked = page.getByRole('alertdialog', { name: `${name} is in use` });
	await expect(asked).toBeVisible();
	await expect(asked.getByRole('button', { name: 'Delete template' })).toHaveCount(0);
	await check(page);
	await asked.getByRole('button', { name: 'Close' }).click();
	await expect(listEntry(page, name)).toBeVisible();
});

test('a built-in template offers a copy and no deleting', async ({ page, fleet }) => {
	await openList(page);

	await more(page, paper).click();

	await expect(page.getByRole('menuitem', { name: 'Copy as new template' })).toBeVisible();
	await expect(page.getByRole('menuitem', { name: 'Delete' })).toHaveCount(0);
	await page.getByRole('menuitem', { name: 'Copy as new template' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'New template' })).toBeVisible();
});

test('a new template does not replace the built-in one that New server starts on', async ({
	page,
	fleet
}) => {
	await fleet.node();
	const name = freshName('newest');
	await addTemplate(fleet, templateYaml(name));

	await page.goto('/servers/new');

	const offered = page.getByRole('group', { name: 'Template', exact: true }).getByRole('radio');
	await expect(page.getByRole('radio', { name: /Minecraft \(Paper\)/ })).toBeChecked(soon);
	await expect(offered.first()).toBeChecked();
	// The new one is in no group, so it is under the others.
	await page.getByText('Other templates', { exact: true }).click();
	await expect(page.getByRole('radio', { name: new RegExp(name) })).toBeAttached();
});

test('an admin reaches Templates from the sidebar and the search', async ({ page, fleet }) => {
	await page.goto('/');
	if (isPhone(page)) await openMenuButton(page).click();
	await page
		.getByRole('navigation', { name: 'Main' })
		.getByRole('link', { name: 'Templates' })
		.click();
	await expect(page.getByRole('heading', { level: 1, name: 'Templates' })).toBeVisible();

	await page.goto('/');
	if (isPhone(page)) await page.getByRole('button', { name: 'Search', exact: true }).click();
	else {
		await expect(page.getByRole('button', { name: /Search servers and pages/ })).toBeVisible();
		await page.keyboard.press('Control+k');
	}
	const palette = page.getByRole('dialog', { name: 'Search' });
	await palette.getByRole('option', { name: 'Templates', exact: true }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Templates' })).toBeVisible();
});

test('someone who is not an admin is shown no template page', async ({ page, fleet }) => {
	const name = freshName('private');
	const template = await addTemplate(fleet, templateYaml(name));
	const server = await fleet.running(undefined, template.id);
	// Every permission there is on a server gives nothing here.
	await signInAsMember(fleet, server, ['console.read', 'startup.read', 'startup.write']);
	const asked: string[] = [];
	page.on('request', (request) => {
		if (request.url().includes('/api/v1/admin/')) asked.push(request.url());
	});

	for (const address of [
		'/admin/templates',
		'/admin/templates/import',
		'/admin/templates/new',
		`/admin/templates/${template.id}`
	]) {
		await page.goto(address);
		await expect(notFoundHeading(page), address).toBeVisible(soon);
		await expect(page.getByText(name)).toHaveCount(0);
	}
	await page.goto('/');
	await expect(listEntry(page, server.name)).toBeVisible();
	if (isPhone(page)) await openMenuButton(page).click();
	await expect(page.getByRole('link', { name: 'Templates' })).toHaveCount(0);
	expect(asked).toEqual([]);
});
