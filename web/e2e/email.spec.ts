// Email settings for admins, and everything that sends a letter once they are there.
import type { Page } from '@playwright/test';
import { password } from './support/env';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	signInHeading,
	submitSignIn
} from './support/fixtures';
import { expect, soon, test as base, type Fleet } from './support/panel';
import { mailServer } from './support/smtp';

type Mail = Awaited<ReturnType<typeof mailServer>>;

const heading = (page: Page, name: string) => page.getByRole('heading', { level: 1, name });
const press = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).click();

// The settings are the whole panel's, so they are removed again after each test.
const test = base.extend<{ mail: Mail }>({
	mail: async ({ fleet, page }, use) => {
		const mail = await mailServer();
		await use(mail);
		await fleet.signIn();
		await fleet.delete('/admin/email');
		mail.close();
	}
});

async function setUp(fleet: Fleet, page: Page, mail: Mail): Promise<void> {
	const reply = await page.request.put(`${fleet.panel.url}/api/v1/admin/email`, {
		headers: { origin: fleet.panel.url },
		data: {
			host: '127.0.0.1',
			port: mail.port,
			security: 'off',
			username: null,
			from_address: 'panel@example.test',
			from_name: 'Kurogane'
		}
	});
	expect(reply.status(), await reply.text()).toBe(200);
}

/** The letter to this address, which is sent after the answer. */
async function letterTo(mail: Mail, email: string) {
	await expect.poll(() => mail.letters.find((letter) => letter.to === email), soon).toBeTruthy();
	return mail.letters.find((letter) => letter.to === email)!;
}

test('an admin sets email up, sends a test letter and turns it off', async ({ page, mail }) => {
	await page.goto('/admin/email');
	await expect(page.getByText('Email is off.')).toBeVisible();
	await page.getByLabel('Mail server').fill('127.0.0.1');
	await page.getByLabel('Port').fill(String(mail.port));
	await page.getByLabel('Security').selectOption('off');
	await page.getByLabel('Sender address').fill('panel@example.test');
	await press(page, 'Save');
	await expect(page.getByText('Email is on.')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await press(page, 'Send a test letter');
	await expect(page.getByRole('status').filter({ hasText: 'handed to' })).toBeVisible(soon);
	expect((await letterTo(mail, 'e2e-admin@example.test')).text).toContain('test letter');

	// A password is asked for again when what it belongs to changes.
	await page.getByLabel('Security').selectOption('starttls');
	await page.getByLabel('Username (optional)').fill('mailer');
	await press(page, 'Save');
	await expect(page.getByText('Enter it again for these settings.')).toBeVisible();

	await press(page, 'Turn email off');
	await press(page, 'Turn off');
	await expect(page.getByText('Email is off.')).toBeVisible();
	await expect(page.getByLabel('Mail server')).toHaveValue('');
});

test('an invite and a forgotten password go out by email', async ({ page, fleet, mail }) => {
	await setUp(fleet, page, mail);
	const name = freshName('mailed');
	const email = `${name}@example.test`;

	await page.goto('/admin/users');
	await page.getByRole('button', { name: 'Invite user' }).first().click();
	await page.getByRole('dialog').getByRole('textbox', { name: 'Email' }).fill(email);
	await expect(page.getByLabel('Send the link by email')).toBeChecked();
	await press(page, 'Send invite');
	await expect(page.getByText('The link was sent by email.')).toBeVisible();
	const invite = await letterTo(mail, email);

	await page.context().clearCookies();
	await page.goto(invite.link);
	await page.getByLabel('Username', { exact: true }).fill(name);
	await page.getByLabel('Password', { exact: true }).fill(password);
	await page.getByLabel('Password again').fill(password);
	await press(page, 'Create account');
	await expect(heading(page, 'Servers')).toBeVisible();

	await page.context().clearCookies();
	mail.letters.length = 0;
	// The same words whether or not there is an account.
	for (const address of [`nobody-${email}`, email]) {
		await page.goto('/sign-in');
		await press(page, 'Forgot password?');
		await page.getByLabel('Email').fill(address);
		await press(page, 'Send the link');
		await expect(heading(page, 'Check your email')).toBeVisible();
	}
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	const reset = await letterTo(mail, email);
	expect(mail.letters).toHaveLength(1);
	await page.goto(reset.link);
	await expect(heading(page, 'Choose a new password')).toBeVisible();
});

test('without email nothing offers to send it', async ({ page, fleet }) => {
	const owner = fleet.user();
	const server = await fleet.create(await fleet.node());
	fleet.give(server, owner);
	await fleet.signIn(owner);
	await page.goto(`/servers/${server.id}/members`);
	await expect(page.getByRole('button', { name: 'Add member' })).toBeEnabled();
	await expect(page.getByRole('button', { name: 'Invite by email' })).toHaveCount(0);

	await page.context().clearCookies();
	await page.goto('/sign-in');
	await expect(signInHeading(page)).toBeVisible();
	await expect(page.getByRole('button', { name: 'Forgot password?' })).toHaveCount(0);
});

test('a server is shared by email address, and accepted by someone with an account by then', async ({
	page,
	fleet,
	mail
}) => {
	await setUp(fleet, page, mail);
	const server = await fleet.create(await fleet.node());
	const owner = fleet.user();
	fleet.give(server, owner);
	await fleet.signIn(owner);
	const later = freshName('later');
	const email = `${later}@example.test`;
	const gone = `${freshName('gone')}@example.test`;

	await page.goto(`/servers/${server.id}/members`);
	for (const address of [email, gone]) {
		await press(page, 'Invite by email');
		const dialog = page.getByRole('dialog', { name: 'Invite by email' });
		await dialog.getByLabel('Email').fill(address);
		await dialog.getByRole('checkbox', { name: /^See live output/ }).check();
		await dialog.getByRole('button', { name: 'Send invite' }).click();
		await expect(dialog).toHaveCount(0);
		await expect(page.getByRole('listitem').filter({ hasText: address })).toBeVisible();
	}
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await press(page, `Withdraw the invite for ${gone}`);
	await press(page, 'Withdraw invite');
	await expect(page.getByRole('listitem').filter({ hasText: gone })).toHaveCount(0);
	const { link } = await letterTo(mail, email);

	// The address gets an account after the invite was made.
	await fleet.signIn();
	const made = await fleet.post('/admin/invites', { email, is_admin: false }, 201);
	await page.context().clearCookies();
	const accepted = await page.request.post(`${fleet.panel.url}/api/v1/auth/invite/accept`, {
		headers: { origin: fleet.panel.url },
		data: { token: made.link.url.split('#')[1], username: later, password }
	});
	expect(accepted.status(), await accepted.text()).toBe(200);
	await page.context().clearCookies();

	await page.goto(link);
	await page.getByLabel('Username', { exact: true }).fill(freshName('other'));
	await page.getByLabel('Password', { exact: true }).fill(password);
	await page.getByLabel('Password again').fill(password);
	await press(page, 'Create account');

	await expect(page.getByText('You have been added. Sign in to see the server.')).toBeVisible();
	await page.getByRole('link', { name: 'Go to sign in' }).click();
	await submitSignIn(page, later);
	await expect(page.getByRole('link', { name: new RegExp(server.name) })).toBeVisible();
});
