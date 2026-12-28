// A server's SFTP page, against the real panel. Every test is its own account, so that none uses
// up another's ten new passwords.
import type { Page } from '@playwright/test';
import { psql } from './support/backend';
import { password as accountPassword } from './support/env';
import {
	expectNoSeriousViolations,
	finishAnimations,
	expectNoSidewaysScrolling,
	isPhone,
	notFoundHeading,
	watchForProblems
} from './support/fixtures';
import { hostKey, sftpPort } from './support/fake-node';
import {
	expect,
	openServer,
	problem,
	publicAddress,
	soon,
	test,
	type Fleet,
	type TestServer
} from './support/panel';

const passwordRequests = '**/sftp/password';
const replaceWarning = 'The old password stops working and open SFTP sessions end.';
const deleteWarning = 'SFTP sign-in stops working and open SFTP sessions end.';
const shownOnce = 'Copy it now. It is not shown again.';
const none = 'You have no password for this server.';
const isSet = 'A password is set since';
const chosen = ' a chosen password ';

const main = (page: Page) => page.getByRole('main');
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const menu = (page: Page) => page.getByRole('navigation', { name: 'Server' });
const menuLink = (page: Page, name: string) => menu(page).getByRole('link', { name, exact: true });
const field = (page: Page) => page.getByLabel('New SFTP password');
const leaveQuestion = (page: Page) =>
	page.getByRole('alertdialog', { name: 'Leave before the password arrives?' });

/** Text and field values alike. */
const shownText = (page: Page) =>
	main(page).evaluate((element) =>
		[element.textContent, ...[...element.querySelectorAll('input')].map((i) => i.value)].join(' ')
	);

/** `ready` is for a page that is never idle, as while a request is held. */
async function check(page: Page, ready?: typeof finishAnimations): Promise<void> {
	await expectNoSidewaysScrolling(page, ready);
	await expectNoSeriousViolations(page, ready);
}

/** The methods of the password requests the page sends from now on. */
function passwordsSent(page: Page): string[] {
	const sent: string[] = [];
	page.on('request', (request) => {
		if (request.url().endsWith('/sftp/password')) sent.push(request.method());
	});
	return sent;
}

const answered = (page: Page) =>
	page.waitForResponse((reply) => reply.url().endsWith('/sftp/password'));

/** A running server and a fresh account, signed in, that owns it or holds only `permissions`. */
async function serverFor(fleet: Fleet, permissions?: string): Promise<TestServer> {
	const server = await fleet.running();
	const user = fleet.user();
	if (permissions === undefined) fleet.give(server, user);
	else {
		psql(
			fleet.panel.databaseUrl,
			`INSERT INTO server_members (server_id, user_id, permissions)
			SELECT '${server.id}', id, '${permissions}' FROM users WHERE username = '${user}'`
		);
	}
	await fleet.signIn(user);
	return server;
}

async function toSftp(page: Page): Promise<void> {
	await menuLink(page, 'SFTP').click();
	await expect(main(page)).toContainText('Host key fingerprint', soon);
}

async function openSftp(page: Page, fleet: Fleet, hasPassword: boolean): Promise<TestServer> {
	const server = await serverFor(fleet);
	if (hasPassword) {
		await fleet.post(`/servers/${server.id}/sftp/password`, undefined, 201);
	}
	await openServer(page, server);
	await toSftp(page);
	return server;
}

/** Leaves by the menu and comes back, which forgets whatever the page held. */
async function leaveAndReturn(page: Page): Promise<void> {
	await menuLink(page, 'Console').click();
	await expect(menuLink(page, 'Console')).toHaveAttribute('aria-current', 'page');
	await toSftp(page);
}

async function setOwn(page: Page, value: string): Promise<void> {
	await field(page).fill(value);
	await button(page, 'Set password').click();
}

/** Whether closing or reloading the tab would ask first. */
const asksBeforeUnload = (page: Page) =>
	page.evaluate(() => {
		const event = new Event('beforeunload', { cancelable: true });
		window.dispatchEvent(event);
		return event.defaultPrevented;
	});

test('the Files page leads to the SFTP page', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const server = await serverFor(fleet);
	await openServer(page, server);
	await menuLink(page, 'Files').click();

	await page.getByRole('link', { name: 'SFTP details', exact: true }).click();

	await expect(page).toHaveURL(new RegExp(`/servers/${server.id}/sftp$`));
	await expect(menuLink(page, 'SFTP')).toHaveAttribute('aria-current', 'page');
	await expect(page.getByRole('dialog')).toHaveCount(0);
	await expect(main(page)).toContainText(none, soon);
	await check(page);
	expect(problems).toEqual([]);
});

test('the two cards stand side by side on wide screens only', async ({ page, fleet }) => {
	await openSftp(page, fleet, false);
	const box = async (name: string) =>
		(await page.getByRole('region', { name, exact: true }).boundingBox())!;

	const connection = await box('Connection');
	const password = await box('Password');

	if (isPhone(page)) {
		expect(password.y).toBeGreaterThanOrEqual(connection.y + connection.height);
	} else {
		expect(password.x).toBeGreaterThanOrEqual(connection.x + connection.width);
		expect(password.y).toBe(connection.y);
	}
	await check(page);
});

test('the SFTP password is shown once', async ({ page, fleet }) => {
	const server = await openSftp(page, fleet, false);
	for (const value of [publicAddress, String(sftpPort), hostKey, `.${server.id.slice(-12)}`]) {
		await expect.poll(() => shownText(page), soon).toContain(value);
	}
	const answer = answered(page);

	await button(page, 'Generate password').click();

	const { password } = await (await answer).json();
	await expect.poll(() => shownText(page)).toContain(password);
	await expect(main(page)).toContainText(shownOnce);
	await expect(button(page, 'Generate password')).toBeVisible();
	await expect(button(page, 'Delete password')).toBeVisible();
	await check(page);
	await leaveAndReturn(page);
	await expect(main(page)).toContainText(isSet, soon);
	expect(await shownText(page)).not.toContain(password);
});

test('replacing or deleting the SFTP password is asked about first', async ({ page, fleet }) => {
	const sent = passwordsSent(page);
	await openSftp(page, fleet, true);
	const alert = main(page).getByRole('alert');

	for (const [action, confirm, warning, other] of [
		['Generate password', 'Replace password', replaceWarning, 'Delete password'],
		['Delete password', 'Delete password', deleteWarning, 'Generate password']
	]) {
		await button(page, action).click();
		await expect(alert).toContainText(warning);
		await expect(button(page, confirm)).toBeVisible();
		await expect(button(page, other)).toHaveCount(0);
		await expect(page.getByRole('dialog'), 'asked in place').toHaveCount(0);
		await check(page);
		await button(page, 'Cancel').click();
		await expect(alert).toHaveCount(0);
		await expect(button(page, action)).toBeFocused();
		await expect(button(page, 'Generate password')).toBeVisible();
		await expect(button(page, 'Delete password')).toBeVisible();
	}
	expect(sent).toEqual([]);

	await button(page, 'Generate password').click();
	const answer = answered(page);
	await button(page, 'Replace password').click();
	const { password } = await (await answer).json();
	await expect.poll(() => shownText(page)).toContain(password);
	await expect(main(page)).toContainText(shownOnce);
	expect(sent).toEqual(['POST']);

	await button(page, 'Delete password').click();
	await button(page, 'Delete password').click();
	await expect(main(page)).toContainText(none, soon);
	await expect(button(page, 'Generate password')).toBeVisible();
	await expect(button(page, 'Delete password')).toHaveCount(0);
	expect(await shownText(page)).not.toContain(password);
	expect(sent).toEqual(['POST', 'DELETE']);
});

// One test for each way out, so that each is well inside the ten seconds the page waits for an
// answer.
for (const [way, attempt] of [
	['by the menu', (page: Page) => menuLink(page, 'Console').click()],
	['with Back', (page: Page) => page.evaluate(() => history.back())]
] as const) {
	test(`leaving ${way} is asked about while a password is being made`, async ({ page, fleet }) => {
		await openSftp(page, fleet, true);
		let release = () => {};
		const held = new Promise<void>((resolve) => (release = resolve));
		await page.route(passwordRequests, async (route) => {
			await held;
			await route.continue();
		});
		const here = page.url();
		expect(await asksBeforeUnload(page)).toBe(false);
		await button(page, 'Generate password').click();
		const sent = page.waitForRequest((request) => request.url().endsWith('/sftp/password'));
		await button(page, 'Replace password').click();
		await sent;

		await expect(button(page, 'Cancel')).toBeDisabled();
		expect(await asksBeforeUnload(page)).toBe(true);
		await attempt(page);
		await expect(leaveQuestion(page)).toBeVisible();
		await page.keyboard.press('Escape');
		await expect(leaveQuestion(page)).toHaveCount(0);
		await attempt(page);
		await expect(leaveQuestion(page)).toBeVisible();
		await check(page, finishAnimations);
		await leaveQuestion(page).getByRole('button', { name: 'Stay' }).click();
		await expect(leaveQuestion(page)).toHaveCount(0);
		await expect(page).toHaveURL(here);

		const answer = answered(page);
		release();
		const { password } = await (await answer).json();
		await expect(main(page)).toContainText(shownOnce, soon);
		await expect.poll(() => shownText(page)).toContain(password);
		// And then the page can be left.
		expect(await asksBeforeUnload(page)).toBe(false);
		await menuLink(page, 'Console').click();
		await expect(menuLink(page, 'Console')).toHaveAttribute('aria-current', 'page');
		await expect(leaveQuestion(page)).toHaveCount(0);
	});
}

test('the page can be left anyway while a password is being made', async ({ page, fleet }) => {
	const server = await openSftp(page, fleet, false);
	// Never answered.
	await page.route(passwordRequests, () => {});
	await button(page, 'Generate password').click();
	await menuLink(page, 'Console').click();

	await leaveQuestion(page).getByRole('button', { name: 'Leave' }).click();

	await expect(page).toHaveURL(new RegExp(`/servers/${server.id}$`));
	await expect(leaveQuestion(page)).toHaveCount(0);
});

for (const [hasPassword, word, chosenWord] of [
	[true, 'replaced', 'replaced'],
	[false, 'made', 'set']
] as const) {
	test(`a password that may have been ${word} without a word is said so`, async ({
		page,
		fleet
	}) => {
		await openSftp(page, fleet, hasPassword);
		let failure: 'network' | 'server' = 'network';
		await page.route(passwordRequests, (route) =>
			failure === 'network'
				? route.abort('connectionreset')
				: route.fulfill(problem(502, 'unavailable'))
		);
		const generate = async () => {
			await button(page, 'Generate password').click();
			if (hasPassword) await button(page, 'Replace password').click();
		};
		const own = async () => {
			await setOwn(page, chosen);
			if (hasPassword) await button(page, 'Replace password').click();
		};
		const unconfirmed = 'The panel did not confirm it. Your password may have been';

		for (failure of ['network', 'server'] as const) {
			for (const [make, said] of [
				[generate, `${unconfirmed} ${word}, so generate a new one.`],
				[own, `${unconfirmed} ${chosenWord}, so set it again.`]
			] as const) {
				await make();
				await expect(main(page)).toContainText(said, soon);
				await check(page);
				await leaveAndReturn(page);
				await expect(main(page)).not.toContainText(said);
			}
		}
	});
}

for (const [retryAfter, when] of [
	['540', 'in 9 minutes'],
	[undefined, 'later']
] as const) {
	test(`too many new passwords: try again ${when}`, async ({ page, fleet }) => {
		await openSftp(page, fleet, false);
		const headers: Record<string, string> = retryAfter ? { 'retry-after': retryAfter } : {};
		await page.route(passwordRequests, (route) =>
			route.fulfill(problem(429, 'rate_limited', headers))
		);
		const said = `Too many new passwords. Try again ${when}.`;

		for (const make of [
			() => button(page, 'Generate password').click(),
			() => setOwn(page, chosen)
		]) {
			await make();
			await expect(main(page)).toContainText(said, soon);
			await expect(main(page)).not.toContainText('did not confirm');
			await check(page);
			await leaveAndReturn(page);
		}
	});
}

test('a chosen password is set and kept nowhere in the browser', async ({ page, fleet }) => {
	const problems = await watchForProblems(page);
	const logged: string[] = [];
	page.on('console', (message) => logged.push(message.text()));
	await openSftp(page, fleet, false);
	const here = page.url();
	const request = page.waitForRequest((sent) => sent.url().endsWith('/sftp/password'));
	const answer = answered(page);

	await setOwn(page, chosen);

	// As typed: the spaces at both ends are part of it.
	expect((await request).postDataJSON()).toEqual({ password: chosen });
	expect((await request).method()).toBe('PUT');
	expect((await answer).status()).toBe(204);
	await expect(field(page)).toHaveValue('');
	await expect(main(page)).toContainText(isSet);
	await expect(page.getByText('Password set', { exact: true })).toBeVisible();
	await expect(page).toHaveURL(here);
	const kept = await page.evaluate(() =>
		JSON.stringify([{ ...localStorage }, { ...sessionStorage }, history.state, document.cookie])
	);
	expect(`${kept} ${logged.join(' ')}`).not.toContain(chosen.trim());
	await check(page);
	expect(problems).toEqual([]);
});

test('a chosen password that breaks a rule is not sent', async ({ page, fleet }) => {
	const sent = passwordsSent(page);
	await openSftp(page, fleet, false);
	await expect(field(page)).toHaveAttribute('autocomplete', 'new-password');
	await expect(field(page)).toHaveAttribute('type', 'password');
	await expect(field(page)).toHaveAccessibleDescription(/12 to 128 characters/);

	for (const [value, said] of [
		['x'.repeat(11), 'Use at least 12 characters.'],
		['x'.repeat(129), 'Use at most 128 characters.'],
		['pässword-long-enough', 'Use only unaccented letters, digits, spaces and common symbols.']
	]) {
		await setOwn(page, value);
		await expect(field(page)).toHaveAttribute('aria-invalid', 'true');
		await expect(field(page)).toHaveAccessibleDescription(new RegExp(said));
		await expect(field(page)).toBeFocused();
		await expect(field(page)).toHaveValue(value);
		await check(page);
	}
	expect(sent).toEqual([]);

	await button(page, 'Show password').click();
	await expect(field(page)).toHaveAttribute('type', 'text');
	await expect(button(page, 'Show password')).toHaveAttribute('aria-pressed', 'true');
});

test("the account's own password is refused beside the field", async ({ page, fleet }) => {
	await openSftp(page, fleet, false);
	const answer = answered(page);

	await setOwn(page, accountPassword);

	expect((await answer).status()).toBe(422);
	await expect(field(page)).toHaveAccessibleDescription(
		/Choose another password than the one of your account\./
	);
	await expect(field(page)).toHaveAttribute('aria-invalid', 'true');
	await expect(field(page)).toBeFocused();
	await expect(main(page)).toContainText(none);
	await check(page);
});

test('replacing your own password is asked about first', async ({ page, fleet }) => {
	const sent = passwordsSent(page);
	await openSftp(page, fleet, true);

	await setOwn(page, chosen);

	await expect(main(page).getByRole('alert')).toContainText(replaceWarning);
	await check(page);
	await button(page, 'Cancel').click();
	await expect(button(page, 'Set password')).toBeFocused();
	await expect(field(page)).toHaveValue(chosen);
	expect(sent).toEqual([]);

	await button(page, 'Set password').click();
	const answer = answered(page);
	await button(page, 'Replace password').click();

	expect((await answer).status()).toBe(204);
	await expect(field(page)).toHaveValue('');
	expect(sent).toEqual(['PUT']);
});

test('files.sftp is enough, without files.read', async ({ page, fleet }) => {
	const server = await serverFor(fleet, '{files.sftp}');
	await openServer(page, server);
	await expect(menuLink(page, 'SFTP')).toBeVisible();
	await expect(menuLink(page, 'Files')).toHaveCount(0);

	await toSftp(page);

	await expect(menuLink(page, 'Files')).toHaveCount(0);
	const answer = answered(page);
	await setOwn(page, chosen);
	expect((await answer).status()).toBe(204);
	await expect(main(page)).toContainText(isSet);
	await check(page);
	await page.goto(`/servers/${server.id}/files`);
	await expect(notFoundHeading(page)).toBeVisible();
});

test('without files.sftp there is no entry and no page', async ({ page, fleet }) => {
	const server = await serverFor(fleet, '{files.read,files.write}');
	await openServer(page, server);
	await expect(menuLink(page, 'Files')).toBeVisible();
	await expect(menuLink(page, 'SFTP')).toHaveCount(0);

	await page.goto(`/servers/${server.id}/sftp`);

	await expect(notFoundHeading(page)).toBeVisible();
	await check(page);
});

test('a suspended server is said to its owner, and lets an admin in', async ({ page, fleet }) => {
	const server = await serverFor(fleet);
	psql(fleet.panel.databaseUrl, `UPDATE servers SET suspended = true WHERE id = '${server.id}'`);
	await page.goto(`/servers/${server.id}/sftp`);

	await expect(page.getByText('The server is suspended')).toBeVisible(soon);
	await expect(main(page)).not.toContainText('Host key fingerprint');
	await expect(button(page, 'Generate password')).toHaveCount(0);
	await check(page);

	await fleet.signIn();
	await page.reload();
	await expect(main(page)).toContainText('Host key fingerprint', soon);
	await expect(button(page, 'Generate password')).toBeVisible();
	await expect(page.getByText('The server is suspended')).toHaveCount(0);
});

test('a password can be set while the node is offline', async ({ page, fleet }) => {
	test.setTimeout(90_000);
	const server = await serverFor(fleet);
	server.node.fake.disconnect();
	await openServer(page, server);
	await menuLink(page, 'SFTP').click();
	await expect(page.getByText('The node is offline')).toBeVisible({ timeout: 45_000 });

	const answer = answered(page);
	await setOwn(page, chosen);

	expect((await answer).status()).toBe(204);
	await expect(main(page)).toContainText(isSet);
	await check(page);
});
