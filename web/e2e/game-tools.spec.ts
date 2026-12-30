// Players, worlds, config, crashes, logs and the server icon against the panel and a fake node,
// with files that a real 1.21.1 server wrote.
import { readFileSync } from 'node:fs';
import type { Page } from '@playwright/test';
import { expectNoSeriousViolations, expectNoSidewaysScrolling } from './support/fixtures';
import { expect, soon, test, type TestServer } from './support/panel';

const testdata = (name: string) =>
	readFileSync(
		new URL(`../../crates/kurogane/src/game/testdata/java1211/${name}`, import.meta.url)
	);

const steve = '5627dd98-e6be-3c21-b8a8-e92344183641';
const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const nav = (page: Page, name: string) =>
	page.getByRole('link', { name, exact: true }).filter({ visible: true }).first().click();

const properties = '# Minecraft\nmotd=A server\nmax-players=20\nwhite-list=false\n';

/** The files of a server that has run once. */
function play(server: TestServer): void {
	const { fake } = server.node;
	const put = (path: string, data: string | Buffer) => fake.put(server.id, path, data);
	put('server.properties', properties);
	for (const file of ['usercache.json', 'ops.json', 'whitelist.json', 'banned-players.json']) {
		put(file, testdata(file));
	}
	// The written log ends after Steve left; he has joined again.
	const joined =
		'[02:40:00] [Server thread/INFO]: Steve[/172.17.0.1:1] logged in with entity id 9 at (0.0, 64.0, 0.0)';
	put('logs/latest.log', `${testdata('latest.log').toString()}\n${joined}\n`);
	put('world/level.dat', testdata('level.dat'));
	put('world/region/r.0.0.mca', 'region');
	put('world/DIM-1/region/r.0.0.mca', 'nether');
	put(`world/playerdata/${steve}.dat`, testdata('player.dat'));
	put(`world/stats/${steve}.json`, testdata('stats.json'));
}

test('players are shown and acted on, running and stopped', async ({ page, fleet }) => {
	const server = await fleet.running();
	play(server);
	const { fake } = server.node;
	await page.goto(`/servers/${server.id}`);
	await nav(page, 'Players');

	await expect(page.getByText('1 online of 20.')).toBeVisible(soon);
	await page.getByRole('button', { name: /^Steve/ }).click();
	const details = page.getByRole('region', { name: 'Player Steve' });
	await expect(details.getByText(/^Saved by the game/)).toBeVisible();
	await expect(details.getByRole('list', { name: 'Inventory' })).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await details.getByRole('button', { name: 'Kick' }).click();
	await dialog(page).getByLabel('Reason (optional)').fill('too loud');
	await dialog(page).getByRole('button', { name: 'Kick' }).click();
	await expect
		.poll(() => fake.commands.map((command) => command.input))
		.toContain('kick Steve too loud');

	await fleet.power(server, 'stop');
	await expect(details.getByRole('button', { name: 'Kick' })).toBeDisabled(soon);
	await expect(page.getByText(/The server is off: operators/)).toBeVisible();

	await button(page, 'Bans').click();
	await button(page, 'Unban: Herobrine').click();
	await dialog(page).getByRole('button', { name: 'Unban' }).click();
	await expect(page.getByText('Nobody is on this list.')).toBeVisible(soon);

	await button(page, 'Whitelist').click();
	await page.getByRole('switch', { name: 'Only players on the whitelist can join' }).click();
	await expect
		.poll(() => fake.file(server.id, 'server.properties')?.toString())
		.toContain('white-list=true');
});

test('a config file is saved, and a change under the form is not lost', async ({ page, fleet }) => {
	const server = await fleet.running();
	play(server);
	const { fake } = server.node;
	await page.goto(`/servers/${server.id}/config`);
	const files = page.getByRole('navigation', { name: 'Config files' });
	await files.getByRole('link', { name: 'server.properties' }).click();

	const motd = page.getByRole('textbox', { name: 'Message of the day' });
	await motd.fill('Friday night');
	await expect(page.getByText('1 unsaved change')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	fake.put(server.id, 'server.properties', properties.replace('=20', '=30'));
	await button(page, 'Save').click();
	await expect(page.getByText('The file has changed since it was opened')).toBeVisible();
	await button(page, 'Reload the file').click();
	await expect(motd).toHaveValue('Friday night');
	await button(page, 'Save').click();
	await expect(page.getByText('1 unsaved change')).toHaveCount(0);
	expect(fake.file(server.id, 'server.properties')?.toString()).toBe(
		properties.replace('=20', '=30').replace('A server', 'Friday night')
	);

	await motd.fill('not saved');
	await nav(page, 'Crashes');
	await expect(dialog(page)).toContainText('1 change is not saved.');
	await button(page, 'Stay').click();
	await expect(motd).toHaveValue('not saved');
});

test('a world is reset by its name, and an archive without one says so', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	play(server);
	const { fake } = server.node;
	await page.goto(`/servers/${server.id}/worlds`);
	const worlds = page.getByRole('list', { name: 'Worlds', exact: true });
	await expect(worlds).toContainText('In use', soon);
	await expect(worlds).toContainText('Nether');
	await expect(button(page, 'Reset world')).toBeDisabled();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await fleet.power(server, 'stop');
	await expect(button(page, 'Reset world')).toBeEnabled(soon);

	await button(page, 'Import world').click();
	await dialog(page).getByLabel('Name of the new world').fill('lobby');
	await dialog(page)
		.getByLabel('Archive from your computer')
		.setInputFiles({ name: 'lobby.zip', mimeType: 'application/zip', buffer: Buffer.from('zip') });
	await dialog(page).getByRole('button', { name: 'Import' }).click();
	await expect(page.getByText('Importing lobby failed.')).toBeVisible(soon);

	await button(page, 'Reset world').click();
	await dialog(page).getByLabel('Type world to confirm').fill('World');
	await dialog(page).getByRole('button', { name: 'Move to trash' }).click();
	await expect(dialog(page)).toContainText('That is not the name of this world.');
	await dialog(page).getByLabel('Type world to confirm').fill('world');
	await dialog(page).getByRole('button', { name: 'Move to trash' }).click();
	await expect(page.getByText('No worlds yet')).toBeVisible(soon);
	expect(fake.file(server.id, 'world/level.dat')).toBeUndefined();
});

test('a crash report names a likely cause, and a log is shared after a warning', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	const report = [
		'---- Minecraft Crash Report ----',
		'Description: <img src=x onerror=alert(1)>',
		'',
		'java.lang.NullPointerException: x',
		'\tat com.example.Pet.tick(Pet.java:1)',
		'',
		'Suspected Mods:',
		'\tPetMod (petmod), Version: 2.1',
		''
	].join('\n');
	server.node.fake.put(server.id, 'crash-reports/crash-1.txt', report);
	// Sharing asks mclo.gs, which a test does not.
	await page.route('**/logs/share', (route) =>
		route.fulfill({ json: { url: 'https://mclo.gs/abc123', hidden: 2 } })
	);
	await page.goto(`/servers/${server.id}/crashes`);

	await expect(page.getByText('Likely cause: petmod')).toBeVisible(soon);
	await expect(page.getByRole('heading', { name: '<img src=x onerror=alert(1)>' })).toBeVisible();
	await expect(page.getByLabel('Stack trace')).toContainText('com.example.Pet.tick');
	await button(page, 'Show the full report').click();
	await expect(page.getByLabel('Full report')).toContainText('Suspected Mods:');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'Share log').click();
	await expect(dialog(page)).toContainText('anyone with the address can read it for 90 days');
	await dialog(page).getByRole('button', { name: 'Share log' }).click();
	await expect(dialog(page)).toContainText('2 values were hidden.');
	await expect(dialog(page).getByRole('link', { name: 'https://mclo.gs/abc123' })).toBeVisible();
});

test('an icon is cut to 64 by 64, uploaded and removed', async ({ page, fleet }) => {
	const server = await fleet.running();
	const { fake } = server.node;
	// The panel answers that there is no icon, which the browser logs.
	await page.goto(`/servers/${server.id}/settings`);
	const picture = await page.evaluate(() => {
		const canvas = document.createElement('canvas');
		canvas.width = 200;
		canvas.height = 100;
		canvas.getContext('2d')?.fillRect(20, 20, 80, 60);
		return canvas.toDataURL('image/png').split(',')[1];
	});
	await page.getByLabel('Choose a picture').setInputFiles({
		name: 'wide.png',
		mimeType: 'image/png',
		buffer: Buffer.from(picture, 'base64')
	});
	await expect(page.getByLabel('How the icon will look')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await button(page, 'Upload icon').click();
	await expect(page.getByRole('img', { name: 'The server’s current icon' })).toBeVisible(soon);
	const png = fake.file(server.id, 'server-icon.png');
	// The width and height in a PNG's header.
	expect([png?.readUInt32BE(16), png?.readUInt32BE(20)]).toEqual([64, 64]);

	await button(page, 'Remove icon').click();
	await expect(page.getByText('There is no icon to show.')).toBeVisible();
	expect(fake.file(server.id, 'server-icon.png')).toBeUndefined();
});
