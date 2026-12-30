// A server's mods and modpacks, as docs/api/content.md describes them. The panel and the fake
// node answer for what is on the disk; only what would come from a source is answered here.
import { randomUUID } from 'node:crypto';
import { mkdirSync } from 'node:fs';
import path from 'node:path';
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, problem, soon, test, type Fleet, type TestServer } from './support/panel';

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

/** So that the panel asks no source about the files it finds. */
function silenceSources(fleet: Fleet): void {
	psql(fleet.panel.databaseUrl, 'UPDATE integrations SET enabled = false');
}

const version = (id: string, name: string) => ({
	source: 'modrinth',
	id,
	project_id: 'essentials',
	name,
	channel: 'release',
	published_at: '2026-01-02T00:00:00Z',
	file_name: `essentials-${name}.jar`,
	size_bytes: 2_000_000,
	game_versions: ['1.21.4'],
	loaders: ['paper'],
	side: 'server',
	blocked: false,
	external_url: null,
	page_url: 'https://modrinth.com/plugin/essentials',
	dependencies: []
});

const project = (title: string) => ({
	source: 'modrinth',
	project_id: 'essentials',
	title,
	summary: 'Commands every server wants.',
	author: 'someone',
	icon_url: null,
	downloads: 12,
	side: 'server',
	page_url: 'https://modrinth.com/plugin/essentials',
	also: []
});

test('files that no source knows are listed, turned off and removed', async ({ page, fleet }) => {
	silenceSources(fleet);
	const server = await fleet.running();
	server.node.fake.put(server.id, 'plugins/homemade.jar', 'a jar of my own');

	await page.goto(`/servers/${server.id}/mods`);
	await expect(page.getByRole('heading', { level: 2, name: 'Plugins' })).toBeVisible(soon);
	await button(page, 'Installed').click();
	const list = page.getByRole('list', { name: 'Installed plugins' });
	await expect(list).toContainText('No source knows this file', soon);
	await expect(list).toContainText('plugins/homemade.jar');
	await expect(page.getByText('Restart the server to load what was installed')).toBeVisible();
	await expect(button(page, 'Restart now')).toBeVisible();
	await check(page);

	const toggle = page.getByRole('switch', { name: 'Turn on homemade.jar' });
	await toggle.click();
	await expect(toggle).not.toBeChecked(soon);
	expect(server.node.fake.file(server.id, 'plugins/homemade.jar.disabled')).toBeDefined();

	await button(page, 'Remove homemade.jar').click();
	await page.getByRole('alertdialog').getByRole('button', { name: 'Remove', exact: true }).click();
	await expect(page.getByRole('heading', { name: 'No plugins yet' })).toBeVisible(soon);
});

test('the plan is shown before installing, with what it replaces', async ({ page, fleet }) => {
	silenceSources(fleet);
	const server = await fleet.running();
	const content = `**/api/v1/servers/${server.id}/content`;
	await page.route(`${content}/search?*`, (route) =>
		route.fulfill({
			json: {
				items: [project('Essentials')],
				problems: [{ source: 'hangar', problem: 'It does not answer.' }],
				more: false
			}
		})
	);
	await page.route(`${content}/projects/**`, (route) =>
		route.fulfill({ json: [version('two', '2.0'), version('one', '1.0')] })
	);
	await page.route(`${content}/plan*`, (route) =>
		route.fulfill({
			json: {
				items: [
					{
						title: 'Essentials',
						version: version('two', '2.0'),
						dependency: false,
						replaces: 'plugins/essentials-1.0.jar'
					}
				],
				conflicts: [{ title: 'Essentials', with: 'OldCommands' }],
				client_only: []
			}
		})
	);
	await page.route(`${content}/install*`, (route) => {
		expect(route.request().postDataJSON()).toEqual({
			items: [{ source: 'modrinth', project_id: 'essentials' }]
		});
		return route.fulfill(problem(409, 'conflict'));
	});

	await page.goto(`/servers/${server.id}/mods`);
	await expect(page.getByText('Hangar did not answer')).toBeVisible(soon);
	await button(page, 'Install Essentials').click();
	const dialog = page.getByRole('dialog');
	await expect(dialog).toContainText('Replaces plugins/essentials-1.0.jar');
	await expect(dialog).toContainText('cannot run beside OldCommands');
	await expect(dialog).toContainText('backed up');
	await check(page);
	await dialog.getByRole('button', { name: 'Back up and install' }).click();
	await expect(dialog.getByRole('alert')).toBeVisible(soon);
});

test('a modpack warns about memory and the world before it is installed', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const packs = `**/api/v1/servers/${server.id}/modpacks`;
	await page.route(`${packs}/search?*`, (route) =>
		route.fulfill({ json: { items: [project('Big Pack')], problems: [], more: false } })
	);
	await page.route(`${packs}/modrinth/essentials`, (route) =>
		route.fulfill({
			json: {
				...project('Big Pack'),
				versions: [
					{
						id: 'v3',
						name: '3.0',
						channel: 'release',
						minecraft: '1.21.1',
						loader: 'fabric',
						published_at: null
					}
				],
				details: {
					version_id: 'v3',
					minecraft: '1.21.1',
					loader: 'fabric',
					loader_version: '0.16.0',
					java: 21,
					memory_bytes: 8 * 1024 ** 3,
					memory_too_low: true
				}
			}
		})
	);
	await page.route(`**/api/v1/servers/${server.id}/modpacks`, (route) => {
		expect(route.request().postDataJSON()).toEqual({
			source: 'modrinth',
			project_id: 'essentials',
			version_id: 'v3',
			new_world: true,
			accept_eula: false
		});
		return route.fulfill(problem(409, 'conflict'));
	});

	await page.goto(`/servers/${server.id}/modpacks`);
	await button(page, 'Details of Big Pack').click(soon);
	await expect(page.getByText('This server has too little memory')).toBeVisible();
	await expect(page.getByText('mods and plugins is removed')).toBeVisible();
	// The server has accepted the EULA already.
	await expect(page.getByRole('checkbox', { name: 'I accept the Minecraft EULA' })).toHaveCount(0);
	await button(page, 'Start a new world').click();
	await expect(page.getByText('The old worlds are moved into the trash.')).toBeVisible();
	await check(page);
	await button(page, 'Back up and install').click();
	await expect(page.getByRole('alert').filter({ hasText: 'That cannot be done' })).toBeVisible(
		soon
	);
});

test('an uploaded pack goes into the files and is asked for there', async ({ page, fleet }) => {
	const server = await fleet.running();
	let asked: unknown;
	await page.route(`**/api/v1/servers/${server.id}/modpacks/upload`, (route) => {
		asked = route.request().postDataJSON();
		return route.fulfill(problem(409, 'conflict'));
	});

	await page.goto(`/servers/${server.id}/modpacks`);
	await button(page, 'Upload a pack file').click(soon);
	const dialog = page.getByRole('dialog');
	await dialog.getByLabel('Pack file').setInputFiles({
		name: 'mine.mrpack',
		mimeType: 'application/zip',
		buffer: Buffer.from('a pack')
	});
	await dialog.getByRole('button', { name: 'Upload and install' }).click();
	await expect(dialog.getByRole('alert')).toContainText('That cannot be done', soon);
	expect(asked).toEqual({ path: '/mine.mrpack', new_world: false, accept_eula: false });
	expect(server.node.fake.file(server.id, 'mine.mrpack')?.toString()).toBe('a pack');
});

/** A pack change that waits for these files of CurseForge, as the panel would have stored it. */
function waiting(fleet: Fleet, server: TestServer, files: number[]): void {
	const id = randomUUID();
	// The panel makes this as it reads a pack.
	mkdirSync(path.join(fleet.panel.data, 'changes', id, 'blocked'), { recursive: true });
	const blocked = files.map((file) => ({ project: 40, file, received: false }));
	psql(
		fleet.panel.databaseUrl,
		`INSERT INTO server_changes (id, server_id, kind, title, status, request, before, was_on,
			blocked)
		SELECT '${id}', id, 'modpack', 'Big Pack', 'waiting_for_files', '{}',
			jsonb_build_object('template_id', template_id, 'image', image, 'command', NULL,
				'variables', '{}'::jsonb), true, '${JSON.stringify(blocked)}'
		FROM servers WHERE id = '${server.id}'`
	);
}

test('blocked files are uploaded together and a wrong one is named', async ({ page, fleet }) => {
	const server = await fleet.running();
	waiting(fleet, server, [401, 402, 403]);
	// The panel asks CurseForge what each file has to be, so its answers are given here. That it
	// compares the hashes is tested in crates/kurogane/tests/api/content.rs.
	const sent: Record<string, string> = {};
	await page.route(`**/api/v1/servers/${server.id}/changes/*/files?*`, async (route) => {
		const name = new URL(route.request().url()).searchParams.get('name') ?? '';
		sent[name] = route.request().postData() ?? '';
		if (name !== 'CurseForge file 401') {
			const refusal = problem(422, 'validation_failed');
			const errors = [{ field: 'name', message: 'This is not the file that was asked for.' }];
			const body = JSON.stringify({ ...JSON.parse(refusal.body), errors });
			return route.fulfill({ ...refusal, body });
		}
		const [change] = await fleet.get(`/servers/${server.id}/changes`);
		change.blocked[0].received = true;
		return route.fulfill({ json: change });
	});

	await page.goto(`/servers/${server.id}`);
	const files = page.getByRole('group', { name: 'Files to download by hand' });
	await expect(files.getByRole('listitem')).toHaveCount(3, soon);
	await files.getByLabel('Files that were downloaded').setInputFiles([
		// The names that are shown while CurseForge cannot be asked.
		{ name: 'CurseForge file 401', mimeType: 'application/zip', buffer: Buffer.from('the first') },
		{ name: 'CurseForge file 402', mimeType: 'application/zip', buffer: Buffer.from('not it') }
	]);
	const rows = files.getByRole('listitem');
	await expect(rows.nth(0)).toContainText('Received', soon);
	await expect(rows.nth(1).getByRole('alert')).toContainText('not the file', soon);
	await expect(rows.nth(2)).toContainText('Missing');
	expect(sent).toEqual({ 'CurseForge file 401': 'the first', 'CurseForge file 402': 'not it' });
	await check(page);
});

test('a Vanilla server is told that it takes no mods', async ({ page, fleet }) => {
	const templates = await fleet.get('/admin/templates?limit=100');
	const vanilla = templates.items.find((one: { slug: string }) => one.slug === 'minecraft-vanilla');
	const server = await fleet.create(await fleet.node(), undefined, vanilla.id, { EULA: 'true' });

	await page.goto(`/servers/${server.id}/mods`);
	await expect(
		page.getByRole('heading', { name: 'This server takes no mods or plugins' })
	).toBeVisible(soon);
	await expect(page.getByRole('link', { name: 'Open Software' })).toBeVisible();
});
