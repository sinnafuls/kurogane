// Template groups: how an admin keeps them, and how New server asks for one first.
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	watchForProblems
} from './support/fixtures';
import { expect, soon, type Fleet } from './support/panel';
import { addTemplate, templateYaml, test as templateTest } from './support/templates';

const paper = 'Minecraft (Paper)';
const begun = ['Minecraft', 'Source engine', 'Other games', 'Applications'];

/** Puts the groups back as a panel begins with them, since the worker's panel is shared. */
const test = templateTest.extend<{ groupsAsBegun: void }>({
	groupsAsBegun: [
		async ({ panel }, use) => {
			await use();
			psql(
				panel.databaseUrl,
				`DELETE FROM template_group_members WHERE slug NOT IN (SELECT slug FROM templates);
				DELETE FROM template_groups WHERE builtin IS NULL;
				UPDATE template_groups SET position = array_position(
					'{minecraft,source,games,apps}'::text[], builtin) - 1;
				UPDATE template_groups SET name = 'Minecraft' WHERE builtin = 'minecraft';
				INSERT INTO template_group_members (slug, group_id)
					SELECT DISTINCT t.slug, g.id FROM templates t
					JOIN template_groups g ON g.builtin = 'minecraft'
					WHERE t.source = 'native'
					ON CONFLICT (slug) DO UPDATE SET group_id = excluded.group_id`
			);
		},
		{ auto: true }
	]
});

const groupNames = async (fleet: Fleet): Promise<string[]> =>
	(await fleet.get('/admin/template-groups')).map((group: { name: string }) => group.name);

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

const section = (page: Page, name: string) =>
	page.getByRole('heading', { level: 2, name, exact: true });

async function openGroups(page: Page) {
	await page.getByRole('button', { name: 'Groups', exact: true }).click();
	const dialog = page.getByRole('dialog', { name: 'Template groups' });
	await expect(dialog).toBeVisible();
	return dialog;
}

async function moveTo(page: Page, template: string, group: string): Promise<void> {
	await page.getByRole('button', { name: `More for ${template}`, exact: true }).click();
	await page.getByRole('menuitem', { name: 'Move to group' }).click();
	const dialog = page.getByRole('dialog', { name: `Move ${template} to a group` });
	await dialog.getByRole('radio', { name: group, exact: true }).check();
	await dialog.getByRole('button', { name: 'Move' }).click();
	await expect(dialog).toHaveCount(0);
}

test('groups are made, renamed, ordered and deleted with the keyboard', async ({ page, fleet }) => {
	const problems = await watchForProblems(page, [['/api/v1/admin/template-groups', 422]]);
	await page.goto('/admin/templates');
	await expect(section(page, 'Minecraft')).toBeVisible(soon);
	const dialog = await openGroups(page);
	const add = dialog.getByRole('textbox', { name: 'New group' });

	await add.fill('Discord bots');
	await add.press('Enter');
	await expect(dialog.getByRole('button', { name: 'Rename Discord bots' })).toBeVisible();
	await expect(add).toHaveValue('');
	await expect(add).toBeFocused();

	await add.fill('minecraft');
	await add.press('Enter');
	await expect(add).toHaveAttribute('aria-invalid', 'true');
	await expect(add).toHaveAccessibleDescription('There is a group with this name already.');
	await check(page);

	await dialog.getByRole('button', { name: 'Rename Discord bots' }).press('Enter');
	const renamed = dialog.getByRole('textbox', { name: 'New name for Discord bots' });
	await expect(renamed).toBeFocused();
	await renamed.fill('Bots');
	await renamed.press('Enter');
	await expect(dialog.getByRole('button', { name: 'Rename Bots' })).toBeFocused();

	const up = dialog.getByRole('button', { name: 'Move Bots up' });
	for (let place = begun.length - 1; place >= 0; place--) {
		await up.press('Enter');
		await expect.poll(async () => (await groupNames(fleet)).indexOf('Bots')).toBe(place);
		// Focus stays with the group, on the other button once it is first.
		await expect(
			place > 0 ? up : dialog.getByRole('button', { name: 'Move Bots down' })
		).toBeFocused();
	}
	await expect(up).toBeDisabled();
	await check(page);

	await dialog.getByRole('button', { name: 'Delete Bots' }).press('Enter');
	const asked = page.getByRole('alertdialog', { name: 'Delete the group Bots?' });
	await expect(asked).toContainText('Its templates stay');
	await check(page);
	await asked.getByRole('button', { name: 'Cancel' }).press('Enter');
	await expect(dialog.getByRole('button', { name: 'Delete Bots' })).toBeFocused();
	await dialog.getByRole('button', { name: 'Delete Bots' }).press('Enter');
	await asked.getByRole('button', { name: 'Delete group' }).press('Enter');
	await expect(asked).toHaveCount(0);
	await expect(add).toBeFocused();
	expect(await groupNames(fleet)).toEqual(begun);
	expect(problems).toEqual([]);
});

test('a moved built-in template is chosen by its group on New server', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	await fleet.node();
	const bot = freshName('bot');
	await addTemplate(fleet, templateYaml(bot));
	await page.goto('/admin/templates');
	await expect(section(page, 'No group')).toBeVisible(soon);
	await moveTo(page, 'Minecraft (Vanilla)', 'Applications');
	await expect(section(page, 'Applications')).toBeVisible();
	// The search still works across the groups.
	await page.getByRole('searchbox', { name: 'Filter templates' }).fill('vanilla');
	await expect(section(page, 'Applications')).toBeVisible();
	await expect(section(page, 'Minecraft')).toHaveCount(0);
	await page.getByRole('searchbox', { name: 'Filter templates' }).fill('');
	await check(page);

	await page.goto('/servers/new');
	const groups = page.getByRole('group', { name: 'Group', exact: true });
	const templates = page.getByRole('group', { name: 'Template', exact: true });
	await expect(groups.getByRole('radio', { name: 'Minecraft', exact: true })).toBeChecked(soon);
	await expect(templates.getByRole('radio', { name: /Minecraft \(Paper\)/ })).toBeChecked();
	await expect(templates.getByRole('radio', { name: /Minecraft \(Vanilla\)/ })).toHaveCount(0);
	await expect(groups.getByRole('radio', { name: 'Source engine' })).toHaveCount(0);
	// The radio itself is out of sight, so its card is pressed, as a person would.
	await templates.getByText('Minecraft (Fabric)', { exact: true }).click();
	await expect(templates.getByRole('radio', { name: /Minecraft \(Fabric\)/ })).toBeChecked();

	// By keyboard: the arrows open the next group, which chooses a template that is in sight.
	await groups.getByRole('radio', { name: 'Minecraft', exact: true }).focus();
	await page.keyboard.press('ArrowRight');
	await expect(groups.getByRole('radio', { name: 'Applications' })).toBeChecked();
	await expect(templates.getByRole('radio', { name: /Minecraft \(Vanilla\)/ })).toBeChecked();
	await page.keyboard.press('ArrowRight');
	await expect(groups.getByRole('radio', { name: 'Other templates' })).toBeChecked();
	await expect(templates.getByRole('radio', { name: new RegExp(bot) })).toBeChecked();
	// Going back finds what was chosen there before.
	await groups.getByText('Minecraft', { exact: true }).click();
	await expect(templates.getByRole('radio', { name: /Minecraft \(Fabric\)/ })).toBeChecked();
	await check(page);
	expect(problems).toEqual([]);
});

test('with one group to show, New server asks for no group', async ({ page, fleet }) => {
	await fleet.node();
	await page.goto('/servers/new');
	await expect(page.getByRole('radio', { name: /Minecraft \(Paper\)/ })).toBeChecked(soon);
	await expect(page.getByRole('group', { name: 'Group', exact: true })).toHaveCount(0);
});

test('a new template goes into the group the admin chose', async ({ page, fleet }) => {
	await page.goto('/admin/templates/new');
	await expect(page.getByRole('button', { name: 'Create template' })).toBeVisible(soon);
	const field = page.getByLabel('Group', { exact: true });
	await expect(field).toContainText('Panel chooses');
	await field.click();
	await page.getByRole('option', { name: 'Applications' }).click();
	await check(page);
	await page.getByRole('button', { name: 'Create template' }).click();
	await expect(page).toHaveURL(/\/admin\/templates$/, soon);

	const groups = await fleet.get('/admin/template-groups');
	const apps = groups.find((group: { name: string }) => group.name === 'Applications');
	expect(apps.templates).toBe(1);
	// The template that was made is the one in it.
	const { items } = await fleet.get('/admin/templates?limit=100');
	expect(items.filter((item: { group_id: string }) => item.group_id === apps.id)).toHaveLength(1);
});

test('a group name is shown as the text it is', async ({ page, fleet }) => {
	const hostile = 'Bots\u202e <img src=x>';
	const group = await fleet.post('/admin/template-groups', { name: hostile }, 201);
	const name = freshName('odd');
	const added = await addTemplate(fleet, templateYaml(name));
	const reply = await page.request.put(
		`${fleet.panel.url}/api/v1/admin/templates/${added.id}/group`,
		{ headers: { origin: fleet.panel.url }, data: { group_id: group.id } }
	);
	expect(reply.status()).toBe(204);

	await page.goto('/admin/templates');
	const heading = page.getByRole('heading', { level: 2 }).filter({ hasText: 'Bots' });
	await expect(heading).toContainText('<img src=x>', soon);
	await expect(heading).toContainText('U+202E');
	await expect(page.locator('img[src="x"]')).toHaveCount(0);
	await check(page);
});

test('the pages hold in both themes', async ({ page, fleet }, info) => {
	await fleet.node();
	await addTemplate(fleet, templateYaml(freshName('themed')));
	for (const theme of ['dark', 'light'] as const) {
		await page.emulateMedia({ colorScheme: theme });
		await page.goto('/admin/templates');
		await expect(section(page, 'Minecraft')).toBeVisible(soon);
		await check(page);
		await page.screenshot({ path: info.outputPath(`list-${theme}.png`) });
		await openGroups(page);
		await check(page);
		await page.screenshot({ path: info.outputPath(`groups-${theme}.png`) });
		await page.goto('/servers/new');
		await expect(page.getByRole('radio', { name: 'Other templates' })).toBeAttached(soon);
		await check(page);
		await page.screenshot({ path: info.outputPath(`new-${theme}.png`) });
	}
});
