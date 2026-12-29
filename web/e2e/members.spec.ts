// Who a server is shared with, and what each of them may do.
import { performance } from 'node:perf_hooks';
import type { Page } from '@playwright/test';
import { readyLine } from './support/fake-node';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	notFoundHeading,
	watchForProblems
} from './support/fixtures';
import { consoleLog, expect, soon, test, type Fleet } from './support/panel';

const members = (id: string) => `/servers/${id}/members`;
const person = (page: Page, name: string) =>
	page.getByRole('region', { name: 'People' }).getByRole('button', { name: new RegExp(name) });
const box = (page: Page, label: string) =>
	page.getByRole('checkbox', { name: new RegExp(`^${label}`) });
const save = (page: Page) => page.getByRole('button', { name: 'Save changes' });

/** A running server with an owner, and one more person on it with these permissions. */
async function shared(fleet: Fleet, permissions: string[]) {
	const server = await fleet.running();
	const owner = fleet.user();
	fleet.give(server, owner);
	const member = fleet.user();
	const { user_id: memberId } = await fleet.share(server, member, permissions);
	return { server, owner, member, memberId };
}

test('the owner changes what a member may do, and it is kept', async ({ fleet, another }) => {
	const { server, owner, member } = await shared(fleet, ['console.read']);
	const page = await another(owner);
	await page.goto(`/servers/${server.id}`);
	await page.getByRole('link', { name: 'Members' }).filter({ visible: true }).first().click();

	await expect(person(page, owner)).toContainText('Owner');
	await person(page, member).click();
	await expect(box(page, 'See live output')).toBeChecked();
	await expect(save(page)).toBeDisabled();
	await box(page, 'Send commands').check();
	await save(page).click();

	await expect(page.getByText('Permissions saved')).toBeVisible();
	expect(await fleet.permissions(server, member)).toEqual(['console.read', 'console.write']);
	await page.reload();
	await person(page, member).click();
	await expect(box(page, 'Send commands')).toBeChecked();
});

test('the owner cannot let a member change the startup command, and is told why', async ({
	fleet,
	another
}) => {
	const { server, owner, member } = await shared(fleet, ['console.read']);
	const page = await another(owner);

	await page.goto(members(server.id));
	await person(page, member).click();

	await expect(box(page, 'Change the startup command')).toBeDisabled();
	await expect(
		page.getByText('Only an admin can let someone change the startup command.')
	).toBeVisible();
	await expect(box(page, 'Change startup variables')).toBeEnabled();
});

test('an admin lets a member change the startup command', async ({ page, fleet }) => {
	const { server, member } = await shared(fleet, ['startup.read']);
	await page.goto(members(server.id));
	await person(page, member).click();

	await box(page, 'Change the startup command').check();
	await save(page).click();

	await expect(page.getByText('Permissions saved')).toBeVisible();
	expect(await fleet.permissions(server, member)).toEqual(['startup.read', 'startup.command']);
});

test('a member who manages others can give only what they hold, and not change themselves', async ({
	fleet,
	another
}) => {
	const { server, member: other } = await shared(fleet, ['console.read']);
	const manager = fleet.user();
	await fleet.share(server, manager, ['members.manage', 'console.read']);
	const page = await another(manager);

	await page.goto(members(server.id));
	await person(page, other).click();

	await expect(box(page, 'Send commands')).toBeDisabled();
	await expect(page.getByText('You can only give what you have yourself.')).toBeVisible();
	await expect(box(page, 'See live output')).toBeEnabled();

	await page.getByRole('button', { name: 'Add member' }).click();
	const adding = page.getByRole('dialog', { name: 'Add member' });
	await expect(adding.getByRole('checkbox', { name: /^Send commands/ })).toBeDisabled();
	await expect(adding.getByText('You can only give what you have yourself.')).toBeVisible();
	await expect(adding.getByRole('checkbox', { name: /^See live output/ })).toBeEnabled();
	await adding.getByRole('button', { name: 'Cancel' }).click();

	await person(page, manager).click();
	await expect(page.getByText('You cannot change your own permissions.')).toBeVisible();
	await expect(box(page, 'Send commands')).toBeDisabled();
	await expect(box(page, 'Manage members')).toBeDisabled();
	await expect(save(page)).toHaveCount(0);
});

test('someone who may not manage members has no members page', async ({ fleet, another }) => {
	const { server, member } = await shared(fleet, ['console.read']);
	const page = await another(member);

	await page.goto(`/servers/${server.id}`);
	await expect(page.getByRole('heading', { level: 1, name: server.name })).toBeVisible();
	await expect(page.getByRole('link', { name: 'Members' })).toHaveCount(0);
	await page.goto(members(server.id));

	await expect(notFoundHeading(page)).toBeVisible();
});

test('removing a member closes the console they have open within 5 seconds', async ({
	fleet,
	another
}) => {
	const { server, member, memberId } = await shared(fleet, ['console.read']);
	const page = await another(member);
	await page.goto(`/servers/${server.id}`);
	await expect(consoleLog(page)).toContainText(readyLine, soon);
	server.node.fake.say(server.id, 'while still a member');
	await expect(consoleLog(page)).toContainText('while still a member');

	const started = performance.now();
	await fleet.delete(`${members(server.id)}/${memberId}`);
	await expect(notFoundHeading(page)).toBeVisible({ timeout: 5000 });

	expect(performance.now() - started).toBeLessThan(5000);
});

test('the members page fits the screen and passes the accessibility check', async ({
	page,
	fleet
}) => {
	const problems = await watchForProblems(page);
	const { server, member } = await shared(fleet, ['console.read', 'files.read']);

	await page.goto(members(server.id));
	await expect(person(page, member)).toBeVisible();
	await expect(box(page, 'See live output')).toBeVisible();

	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	expect(problems).toEqual([]);
});

test('the owner adds someone to the server, and removes them again', async ({ fleet, another }) => {
	const server = await fleet.running();
	const owner = fleet.user();
	fleet.give(server, owner);
	const friend = fleet.user();
	const page = await another(owner);
	await page.goto(members(server.id));
	await page.getByRole('button', { name: 'Add member' }).click();
	const form = page.getByRole('dialog', { name: 'Add member' });
	await form.getByLabel('Username or email').fill(`${friend}@example.test`);
	await form.getByRole('checkbox', { name: /^See live output/ }).check();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await form.getByRole('button', { name: 'Add member' }).click();

	await expect(form).toHaveCount(0);
	await expect(person(page, friend)).toBeVisible();
	expect(await fleet.permissions(server, friend)).toEqual(['console.read']);

	await person(page, friend).click();
	await page.getByRole('button', { name: 'Remove member' }).click();
	const sure = page.getByRole('alertdialog', { name: `Remove ${friend}?` });
	await sure.getByRole('button', { name: 'Remove member' }).click();

	await expect(person(page, friend)).toHaveCount(0);
	await expect.poll(() => fleet.permissions(server, friend)).toBeUndefined();
});

test('a member leaves a server from its menu', async ({ fleet, another }) => {
	const { server, member } = await shared(fleet, ['console.read']);
	const page = await another(member);
	await page.goto(`/servers/${server.id}`);
	await expect(consoleLog(page)).toContainText(readyLine, soon);

	await page
		.getByRole('button', { name: 'More actions' })
		.filter({ visible: true })
		.first()
		.click();
	await page.getByRole('menuitem', { name: 'Leave server' }).click();
	const sure = page.getByRole('alertdialog', { name: `Leave ${server.name}?` });
	await sure.getByRole('button', { name: 'Leave server' }).click();

	await expect(page.getByText('You left the server')).toBeVisible();
	await expect(page).toHaveURL((url) => url.pathname === '/');
	await expect(page.getByRole('heading', { level: 1, name: 'Servers' })).toBeVisible();
	await expect(page.getByText(server.name)).toHaveCount(0);
	expect(await fleet.permissions(server, member)).toBeUndefined();
});
