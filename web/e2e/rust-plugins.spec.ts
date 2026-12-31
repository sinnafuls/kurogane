// The plugins of a server of the game Rust, as docs/api/rust.md describes them. The panel and the
// fake node answer for what is on the disk; what would come from uMod is answered here, and how
// the panel asks it is tested in crates/kurogane/tests/api/umod.rs.
import { psql } from './support/backend';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, soon } from './support/panel';
import { addTemplate, templateYaml, test } from './support/templates';

test('a plugin that was changed by hand is replaced only when that is confirmed', async ({
	page,
	fleet
}) => {
	// uMod is off, so the panel asks nobody about the files.
	psql(fleet.panel.databaseUrl, 'UPDATE integrations SET enabled = false');
	const yaml = templateYaml('Rust for a test').replace('[tiny-game]', '[rust]');
	const template = await addTemplate(fleet, yaml);
	const server = await fleet.running(undefined, template.id);
	server.node.fake.put(server.id, 'carbon/config.json', '{}');
	server.node.fake.put(
		server.id,
		'carbon/plugins/Vanish.cs',
		'[Info("Vanish", "ann", "1.0.0")]\nclass Vanish {}'
	);
	const content = `**/api/v1/servers/${server.id}/content`;
	await page.route(content, async (route) => {
		const answer = await route.fetch();
		const body = await answer.json();
		body.items[0] = { ...body.items[0], source: 'umod', project_id: 'Vanish', edited: true };
		body.items[0].update = {
			source: 'umod',
			id: '2.0.0',
			project_id: 'Vanish',
			name: '2.0.0',
			channel: 'release',
			published_at: null,
			file_name: 'Vanish.cs',
			size_bytes: 0,
			game_versions: [],
			loaders: [],
			side: 'server',
			blocked: false,
			external_url: null,
			page_url: 'https://umod.org/plugins/vanish',
			dependencies: []
		};
		body.problems = [{ source: 'umod', problem: 'uMod could not be reached.' }];
		await route.fulfill({ response: answer, json: body });
	});
	let asked: unknown;
	await page.route(`${content}/update`, (route) => {
		asked = route.request().postDataJSON();
		return route.fulfill({ status: 409, json: { code: 'conflict', detail: 'Not now.' } });
	});

	await page.goto(`/servers/${server.id}/mods`);
	await expect(page.getByRole('heading', { level: 2, name: 'Plugins' })).toBeVisible(soon);
	// With uMod off there is nothing to search, which is not the same as no results.
	await expect(page.getByText('uMod is turned off')).toBeVisible(soon);
	await page.getByRole('button', { name: 'Installed', exact: true }).click();
	await expect(page.getByText('uMod could not be asked')).toBeVisible(soon);
	const list = page.getByRole('list', { name: 'Installed plugins' });
	await expect(list).toContainText('carbon/plugins/Vanish.cs');
	await expect(list).toContainText('Changed by hand');
	await expect(page.getByText('Restart the server to load')).toHaveCount(0);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await list.getByRole('button', { name: 'Update Vanish', exact: true }).click();
	const dialog = page.getByRole('alertdialog');
	await expect(dialog).toContainText('changes are lost');
	expect(asked).toBeUndefined();
	await dialog.getByRole('button', { name: 'Update', exact: true }).click();
	await expect.poll(() => asked).toEqual({ ids: [expect.any(String)] });
	// The list is read again after the answer, through the route above.
	await page.unrouteAll({ behavior: 'wait' });
});
