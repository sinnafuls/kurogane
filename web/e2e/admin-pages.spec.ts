// SSH keys and one's own activity, mounts, and the template catalogue.
import { generateKeyPairSync } from 'node:crypto';
import type { Page } from '@playwright/test';
import { password } from './support/env';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	freshName,
	notFoundHeading
} from './support/fixtures';
import { expect, soon, test } from './support/panel';

const press = (page: Page, name: string) => page.getByRole('button', { name, exact: true }).click();

/** A public key as `ssh-keygen` writes one. */
function publicKey(): string {
	const jwk = generateKeyPairSync('ed25519').publicKey.export({ format: 'jwk' });
	const part = (bytes: Buffer) => {
		const length = Buffer.alloc(4);
		length.writeUInt32BE(bytes.length);
		return Buffer.concat([length, bytes]);
	};
	const wire = Buffer.concat([
		part(Buffer.from('ssh-ed25519')),
		part(Buffer.from(jwk.x!, 'base64url'))
	]);
	return `ssh-ed25519 ${wire.toString('base64')} e2e`;
}

test('a person adds and deletes an SSH key, and finds both in their activity', async ({
	page,
	fleet
}) => {
	await fleet.signIn(fleet.user());
	const name = freshName('laptop');
	await page.goto('/account');
	await press(page, 'Add SSH key');
	const dialog = page.getByRole('dialog', { name: 'Add SSH key' });
	await dialog.getByLabel('Name').fill(name);
	await dialog.getByLabel('Public key').fill(publicKey());
	await dialog.getByLabel('Your password').fill('not-the-password');
	await dialog.getByRole('button', { name: 'Add key' }).click();
	await expect(dialog.getByText(/password/i).last()).toBeVisible();
	await dialog.getByLabel('Your password').fill(password);
	await dialog.getByRole('button', { name: 'Add key' }).click();

	const entry = page.getByRole('listitem').filter({ hasText: name });
	await expect(entry).toContainText('SHA256:');
	await expect(entry).toContainText('Never used.');
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await press(page, `Delete ${name}`);
	await press(page, 'Delete key');
	await expect(entry).toHaveCount(0);

	await page.getByRole('link', { name: 'Your activity' }).click();
	await expect(page.getByRole('heading', { level: 1, name: 'Your activity' })).toBeVisible();
	await expect(page.getByText('Added SSH key').filter({ visible: true }).first()).toBeVisible();
	await expect(page.getByText('Deleted SSH key').filter({ visible: true }).first()).toBeVisible();
	await expect(page.getByRole('button', { name: /Export/ })).toHaveCount(0);
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
});

test('a mount offers only what the chosen nodes allow, and is edited and deleted', async ({
	page,
	fleet
}) => {
	const [one, two] = [await fleet.node(), await fleet.node()];
	const own = `/srv/${freshName('maps')}`;
	one.fake.mounts = ['/srv/shared', own];
	two.fake.mounts = ['/srv/shared'];
	await one.fake.connect();
	await two.fake.connect();
	const name = freshName('mount');

	await page.goto('/admin/mounts');
	await page.getByRole('button', { name: 'Add mount' }).click();
	const dialog = page.getByRole('dialog');
	await dialog.getByLabel('Name').fill(name);
	await dialog.getByRole('checkbox', { name: new RegExp(one.name) }).check();
	const directory = dialog.getByLabel('Directory on the node');
	await expect(directory.getByRole('option', { name: own })).toBeAttached();
	await dialog.getByRole('checkbox', { name: new RegExp(two.name) }).check();
	await expect(directory.getByRole('option', { name: own })).toHaveCount(0);
	await directory.selectOption('/srv/shared');
	await dialog.getByLabel('Path in the container').fill('/mnt/shared');
	await expectNoSeriousViolations(page);
	await dialog.getByRole('button', { name: 'Add mount' }).click();

	const entry = page.getByRole('listitem').filter({ hasText: name });
	await expect(entry).toContainText('/srv/shared → /mnt/shared');
	await expect(entry).toContainText('Read only.');
	await press(page, `Edit ${name}`);
	await dialog.getByLabel('Read only').uncheck();
	await dialog.getByRole('button', { name: 'Save changes' }).click();
	await expect(entry).toContainText('Servers can write to it.');
	await expectNoSidewaysScrolling(page);
	await press(page, `Delete ${name}`);
	await press(page, 'Delete mount');
	await expect(entry).toHaveCount(0);
});

test('with no directory allowed the mounts page says how to allow one', async ({ page, fleet }) => {
	void fleet;
	await page.route('**/api/v1/admin/nodes?*', (route) => route.fulfill({ json: { items: [] } }));
	await page.goto('/admin/mounts');
	await expect(page.getByText('AKAGANE_MOUNTS', { exact: true })).toBeVisible();
	await expect(page.getByRole('button', { name: 'Add mount' })).toBeDisabled();
});

test('a catalogue entry is added with one click and links to its template', async ({
	page,
	fleet
}) => {
	void fleet;
	await page.goto('/admin/templates');
	await page.getByRole('link', { name: 'Catalogue' }).click();
	const entry = page
		.getByRole('listitem')
		.filter({ has: page.getByRole('button', { name: /^Add / }) });
	const first = entry.first().getByRole('heading', { level: 3 });
	const name = await first.innerText();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);
	await press(page, `Add ${name}`);
	await expect(page.getByText(`${name} added`)).toBeVisible(soon);
	await page.getByRole('link', { name: `View template ${name}` }).click();
	await expect(page).toHaveURL(/\/admin\/templates\/[0-9a-f-]{36}$/);
});

test('an entry that needs root is added only after the word is typed', async ({ page, fleet }) => {
	void fleet;
	// No entry of today's catalogue needs root, so the list and the answer are given here.
	const entry = {
		id: 'rooted',
		name: 'Rooted game',
		description: 'A game.',
		group: 'Games',
		needs_root: true,
		notes: [],
		template_id: null
	};
	const sent: unknown[] = [];
	await page.route('**/api/v1/admin/catalogue', (route) => route.fulfill({ json: [entry] }));
	await page.route('**/api/v1/admin/catalogue/rooted', (route) => {
		sent.push(route.request().postDataJSON());
		return route.fulfill({ status: 201, json: { template: { id: 'made' } } });
	});
	await page.goto('/admin/templates/catalogue');

	await press(page, 'Add Rooted game');
	const dialog = page.getByRole('dialog');
	await expect(dialog).toBeVisible();
	expect(sent).toEqual([]);
	await dialog.getByRole('textbox').fill('root');
	await dialog.getByRole('button', { name: 'Add template' }).click();

	await expect(page.getByRole('link', { name: 'View template Rooted game' })).toBeVisible();
	expect(sent).toEqual([{ accept_root: true }]);
});

test('someone who is not an admin is shown none of the new admin pages', async ({
	page,
	fleet
}) => {
	await fleet.signIn(fleet.user());
	for (const address of ['/admin/email', '/admin/mounts', '/admin/templates/catalogue']) {
		await page.goto(address);
		await expect(notFoundHeading(page), address).toBeVisible();
	}
});
