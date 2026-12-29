// The Startup page, as design 16 draws it, and the upgrade to a newer version of the template.
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	notFoundHeading,
	watchForProblems
} from './support/fixtures';
import { expect, openServer, soon, type Fleet, type TestServer } from './support/panel';
import {
	addTemplate,
	command,
	saveTemplate,
	serverName,
	signInAsMember,
	templateYaml,
	variables,
	type TemplateText,
	test
} from './support/templates';

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const field = (page: Page, label: string) => page.getByLabel(label, { exact: true });
const commandBox = (page: Page) => page.getByRole('textbox', { name: 'Startup command' });
const title = (page: Page) => page.getByRole('heading', { level: 2, name: 'Startup' });
const applied = 'Startup saved. It applies the next time the server starts.';
const newer = 'A newer version of the template is ready';

async function check(page: Page): Promise<void> {
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
}

async function game(fleet: Fleet, text: TemplateText = {}) {
	const name = freshName('game');
	const template = await addTemplate(fleet, templateYaml(name, { variables, ...text }));
	const server = await fleet.running(undefined, template.id);
	return { name, template, server };
}

async function open(page: Page, server: TestServer): Promise<void> {
	await openServer(page, server);
	await page.getByRole('link', { name: 'Startup', exact: true }).click();
	await expect(title(page)).toBeVisible();
	await expect(page.getByRole('heading', { level: 3, name: 'Settings' })).toBeVisible(soon);
}

const startup = (fleet: Fleet, server: TestServer) => fleet.get(`/servers/${server.id}/startup`);
const valueOf = async (fleet: Fleet, server: TestServer, key: string) =>
	(await startup(fleet, server)).variables.find((variable: any) => variable.key === key).value;

const commandsTo = (server: TestServer, kind: string) =>
	server.node.fake.commands.filter((sent) => sent.serverId === server.id && sent.kind === kind);

test('an admin sees the command, the image and every variable', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const { server } = await game(fleet);

	await open(page, server);

	await expect(page).toHaveTitle(`${server.name} · Startup · Kurogane`);
	await expect(page.getByRole('heading', { level: 1, name: server.name })).toBeVisible();
	await expect(page.getByText('Changes apply the next time the server starts.')).toBeVisible();
	await expect(page.getByRole('heading', { level: 3, name: 'Startup command' })).toBeVisible();
	await expect(page.getByText('{{SERVER_NAME}}')).toBeVisible();
	await expect(button(page, 'Edit')).toBeVisible();
	await expect(button(page, 'Reset to default')).toHaveCount(0);
	await expect(button(page, 'Stable')).toHaveAttribute('aria-pressed', 'true');
	await expect(button(page, 'Beta')).toHaveAttribute('aria-pressed', 'false');
	for (const variable of variables) {
		await expect(page.getByText(variable.label, { exact: true })).toBeVisible();
		await expect(page.getByText(variable.key, { exact: true })).toBeVisible();
	}
	await expect(field(page, 'Server name')).toHaveValue('My server');
	await expect(field(page, 'Admin password')).toHaveValue('sesame');
	await expect(page.getByRole('switch', { name: 'Fighting' })).toBeChecked();
	await expect(page.getByText('Hidden from members')).toHaveCount(1);
	await expect(page.getByText('Admins only')).toHaveCount(1);
	await expect(button(page, 'Save changes')).toBeDisabled();
	await expect(button(page, 'Discard')).toBeDisabled();
	await expect(page.getByRole('searchbox', { name: 'Filter settings' })).toHaveCount(0);
	// A running server cannot be reinstalled.
	await expect(page.getByRole('heading', { name: 'Reinstall server' })).toHaveCount(0);
	await check(page);
	expect(problems).toEqual([]);
});

test('saved settings reach the node and leave the running server alone', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const { server } = await game(fleet);
	await open(page, server);
	const starts = commandsTo(server, 'start').length;
	const before = commandsTo(server, 'apply').length;

	await field(page, 'Server name').fill('Hi $(touch pwned)');
	await field(page, 'Player slots').fill('32');
	await page.getByRole('switch', { name: 'Fighting' }).click();
	await field(page, 'Difficulty').click();
	await page.getByRole('option', { name: 'hard' }).click();
	await button(page, 'Beta').click();
	await button(page, 'Save changes').click();

	await expect(page.getByText(applied)).toBeVisible(soon);
	await expect(button(page, 'Save changes')).toBeDisabled();
	const stored = await startup(fleet, server);
	expect(stored.image).toBe('example.test/game:2');
	expect(Object.fromEntries(stored.variables.map((v: any) => [v.key, v.value]))).toMatchObject({
		SERVER_NAME: 'Hi $(touch pwned)',
		MAX_PLAYERS: '32',
		PVP: 'false',
		DIFFICULTY: 'hard'
	});
	await expect.poll(() => commandsTo(server, 'apply').length, soon).toBeGreaterThan(before);
	expect(commandsTo(server, 'apply').at(-1)!.spec).toMatchObject({
		image: 'example.test/game:2',
		environment: { SERVER_NAME: 'Hi $(touch pwned)', MAX_PLAYERS: '32', PVP: 'false' }
	});
	expect(commandsTo(server, 'start')).toHaveLength(starts);
	expect(commandsTo(server, 'restart')).toHaveLength(0);
	expect(commandsTo(server, 'stop')).toHaveLength(0);
	expect(problems).toEqual([]);
});

test('an admin changes the command and goes back to the template', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await open(page, server);

	await button(page, 'Edit').click();
	await expect(commandBox(page)).toHaveValue(command);
	await commandBox(page).fill('./other --port {{SERVER_PORT}}');
	await button(page, 'Save changes').click();
	await expect(page.getByText(applied)).toBeVisible(soon);
	expect((await startup(fleet, server)).command).toBe('./other --port {{SERVER_PORT}}');
	await expect(page.getByText("Changed from the template's command.")).toBeVisible();

	await button(page, 'Reset to default').click();
	await button(page, 'Save changes').click();
	await expect.poll(async () => (await startup(fleet, server)).command, soon).toBe(command);
	await expect(button(page, 'Reset to default')).toHaveCount(0);
});

test('leaving the console before its output is drawn breaks nothing', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	const problems = await watchForProblems(page);
	// The terminal draws in timers without a delay. They are held until the page was left.
	await page.addInitScript(() => {
		const real = window.setTimeout;
		const held: (() => void)[] = [];
		const release = () => held.splice(0).forEach((run) => real(run, 0));
		const hold = (run: () => void, delay?: number, ...rest: unknown[]) =>
			delay === undefined ? held.push(run) : real(run, delay, ...rest);
		Object.assign(window, { setTimeout: hold, release, held });
	});
	await openServer(page, server);
	await expect(page.locator('.xterm')).toBeVisible();
	await page.getByRole('link', { name: 'Startup', exact: true }).click();
	await expect(page.locator('.xterm')).toHaveCount(0);

	const drawn = await page.evaluate(async () => {
		const timers = window as unknown as { held: unknown[]; release: () => void };
		const count = timers.held.length;
		timers.release();
		await new Promise((done) => window.setTimeout(done, 100));
		return count;
	});
	expect(drawn).toBeGreaterThan(0);
	expect(problems).toEqual([]);
});

test('a refusal is shown under the field and nothing is stored', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	const problems = await watchForProblems(page, [[`/api/v1/servers/${server.id}/startup`, 422]]);
	await open(page, server);

	await field(page, 'Player slots').fill('65');
	await button(page, 'Save changes').click();
	await expect(field(page, 'Player slots')).toHaveAttribute('aria-invalid', 'true');
	await expect(field(page, 'Player slots')).toBeFocused();
	await expect(field(page, 'Player slots')).toHaveAccessibleDescription(/\S/);
	await check(page);
	expect(await valueOf(fleet, server, 'MAX_PLAYERS')).toBe('10');

	await button(page, 'Discard').click();
	await expect(field(page, 'Player slots')).toHaveValue('10');
	await button(page, 'Edit').click();
	await commandBox(page).fill('./server {{NOPE}}');
	await button(page, 'Save changes').click();

	await expect(commandBox(page)).toHaveAccessibleDescription(
		/\{\{NOPE\}\} is not a variable/,
		soon
	);
	await expect(commandBox(page)).toBeFocused();
	expect((await startup(fleet, server)).command).toBe(command);
	expect(problems).toEqual([]);
});

test('a member who may write changes only what members may', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await signInAsMember(fleet, server, ['console.read', 'startup.read', 'startup.write']);
	const problems = await watchForProblems(page);

	await open(page, server);

	await expect(page.getByText('Only an admin can change the command.')).toBeVisible();
	await expect(button(page, 'Edit')).toHaveCount(0);
	await expect(field(page, 'Admin password')).toHaveCount(0);
	await expect(page.getByText('ADMIN_PASSWORD')).toHaveCount(0);
	await expect(field(page, 'Licence')).toHaveValue('abc');
	await expect(field(page, 'Licence')).not.toBeEditable();
	await expect(page.getByText('Set by an admin')).toHaveCount(1);
	await expect(page.getByText(newer)).toHaveCount(0);
	await check(page);

	await field(page, 'Server name').fill('Mine now');
	await button(page, 'Save changes').click();
	await expect(page.getByText(applied)).toBeVisible(soon);
	expect(await valueOf(fleet, server, 'SERVER_NAME')).toBe('Mine now');
	expect(problems).toEqual([]);
});

test('a member who was granted the command changes it', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	const granted = ['console.read', 'startup.read', 'startup.write', 'startup.command'];
	await signInAsMember(fleet, server, granted);
	const problems = await watchForProblems(page);
	await open(page, server);

	await expect(page.getByText('Only an admin can change the command.')).toHaveCount(0);
	await expect(page.getByText('ADMIN_PASSWORD')).toHaveCount(0);
	await button(page, 'Edit').click();
	await commandBox(page).fill('./mine --port {{SERVER_PORT}}');
	await button(page, 'Save changes').click();

	await expect(page.getByText(applied)).toBeVisible(soon);
	expect((await startup(fleet, server)).command).toBe('./mine --port {{SERVER_PORT}}');
	expect(problems).toEqual([]);
});

test('a member who may only read can change nothing', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await signInAsMember(fleet, server, ['console.read', 'startup.read']);

	await open(page, server);

	await expect(page.getByText('You can see these settings but not change them.')).toBeVisible();
	await expect(button(page, 'Save changes')).toHaveCount(0);
	await expect(button(page, 'Discard')).toHaveCount(0);
	await expect(button(page, 'Edit')).toHaveCount(0);
	await expect(field(page, 'Server name')).not.toBeEditable();
	await expect(page.getByRole('switch', { name: 'Fighting' })).toBeDisabled();
	await expect(field(page, 'Difficulty')).toBeDisabled();
	await expect(button(page, 'Beta')).toBeDisabled();
	await check(page);
});

test('a member without startup.read is shown no Startup page', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await signInAsMember(fleet, server, ['console.read']);

	await openServer(page, server);
	await expect(page.getByRole('link', { name: 'Startup', exact: true })).toHaveCount(0);
	await page.goto(`/servers/${server.id}/startup`);

	await expect(notFoundHeading(page)).toBeVisible(soon);
	await expect(page.getByText('SERVER_NAME')).toHaveCount(0);
});

test('a suspended server says so instead of its settings', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await signInAsMember(fleet, server, ['startup.read', 'startup.write']);
	psql(fleet.panel.databaseUrl, `UPDATE servers SET suspended = true WHERE id = '${server.id}'`);

	await page.goto(`/servers/${server.id}/startup`);

	await expect(page.getByText('The server is suspended')).toBeVisible(soon);
	await expect(page.getByText('SERVER_NAME')).toHaveCount(0);
	await expect(button(page, 'Save changes')).toHaveCount(0);
	await check(page);
});

test('settings are stored while the node is offline and applied when it is back', async ({
	page,
	fleet
}) => {
	test.setTimeout(150_000);
	const { server } = await game(fleet);
	await open(page, server);

	server.node.fake.disconnect();
	// The panel notices a lost node on a 30 second sweep.
	await expect(page.getByText('The node is offline')).toBeVisible({ timeout: 45_000 });
	await check(page);
	await field(page, 'Server name').fill('While away');
	await button(page, 'Save changes').click();
	await expect(page.getByText(applied)).toBeVisible(soon);
	const before = commandsTo(server, 'apply').length;

	await server.node.fake.connect();

	await expect.poll(() => commandsTo(server, 'apply').length, soon).toBeGreaterThan(before);
	expect(commandsTo(server, 'apply').at(-1)!.spec!.environment.SERVER_NAME).toBe('While away');
});

test('a stopped server is reinstalled from here after typing its name', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await fleet.power(server, 'stop');
	await fleet.state(server, 'offline');
	await open(page, server);
	const installs = commandsTo(server, 'install').length;
	const asked = page.getByRole('dialog', { name: `Reinstall ${server.name}?` });
	const alert = page.getByRole('alertdialog', { name: `Reinstall ${server.name}?` });
	const dialog = asked.or(alert);

	await button(page, 'Reinstall').click();
	await expect(dialog).toBeVisible();
	await check(page);
	await dialog.getByLabel(`Type ${server.name} to confirm`).fill(server.name);
	await dialog.getByRole('button', { name: 'Reinstall', exact: true }).click();

	await expect.poll(() => commandsTo(server, 'install').length, soon).toBe(installs + 1);
});

test('more than ten variables can be filtered', async ({ page, fleet }) => {
	const many = Array.from({ length: 11 }, (_, at) => ({
		...serverName,
		key: `SETTING_${at}`,
		label: `Setting number ${at}`
	}));
	const { server } = await game(fleet, { variables: many, startup: './server' });
	await open(page, server);
	const filter = page.getByRole('searchbox', { name: 'Filter settings' });

	await filter.fill('setting_7');
	await expect(field(page, 'Setting number 7')).toBeVisible();
	await expect(field(page, 'Setting number 1')).toHaveCount(0);
	await check(page);
	await filter.fill('nothing has this');
	await expect(page.getByText('No setting has that name or key.')).toBeVisible();
	await filter.fill('');
	await expect(field(page, 'Setting number 10')).toBeVisible();
});

test('leaving with unsaved settings asks first', async ({ page, fleet }) => {
	const { server } = await game(fleet);
	await open(page, server);
	const asked = page.getByRole('alertdialog', { name: 'Leave without saving?' });
	await field(page, 'Server name').fill('Not saved');
	const leave = () => page.getByRole('link', { name: 'Console', exact: true }).first().click();

	await leave();
	await expect(asked).toBeVisible();
	await check(page);
	await asked.getByRole('button', { name: 'Stay' }).click();
	await expect(field(page, 'Server name')).toHaveValue('Not saved');

	await leave();
	await asked.getByRole('button', { name: 'Leave' }).click();

	await expect(title(page)).toHaveCount(0);
	expect(await valueOf(fleet, server, 'SERVER_NAME')).toBe('My server');
});

test('an admin reviews what an upgrade changes and chooses what is new', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const { name, template, server } = await game(fleet);
	const next = [
		...variables.filter((variable) => variable.key !== 'LICENCE'),
		{ ...serverName, key: 'MOTTO', label: 'Motto', default: 'Onward' }
	];
	const second = await saveTemplate(
		page,
		fleet,
		template.id,
		templateYaml(name, { variables: next })
	);
	await open(page, server);
	await expect(page.getByText(newer)).toBeVisible();
	await check(page);

	await field(page, 'Server name').fill('Unsaved');
	await expect(button(page, 'Review upgrade')).toBeDisabled();
	await button(page, 'Discard').click();
	await button(page, 'Review upgrade').click();

	const dialog = page.getByRole('dialog', { name: 'Upgrade to version 2?' });
	await expect(dialog).toBeVisible();
	await expect(dialog.getByText('LICENCE', { exact: true })).toBeVisible();
	const chosen = dialog.getByRole('group', { name: 'Settings to choose' });
	await expect(chosen.getByLabel('Motto', { exact: true })).toHaveValue('Onward');
	await expect(chosen.getByLabel('Server name', { exact: true })).toHaveCount(0);
	await check(page);
	await chosen.getByLabel('Motto', { exact: true }).fill('Forward');
	await dialog.getByRole('button', { name: 'Upgrade server' }).click();

	await expect(page.getByText('Upgraded to version 2. It applies at the next start.')).toBeVisible(
		soon
	);
	await expect(dialog).toHaveCount(0);
	await expect(page.getByText(newer)).toHaveCount(0);
	await expect(field(page, 'Motto')).toHaveValue('Forward');
	await expect(field(page, 'Licence')).toHaveCount(0);
	const stored = await startup(fleet, server);
	expect(stored).toMatchObject({ template_version: 2, latest_template_id: null });
	expect(second.version).toBe(2);
	expect(commandsTo(server, 'restart')).toHaveLength(0);
	expect(problems).toEqual([]);
});
