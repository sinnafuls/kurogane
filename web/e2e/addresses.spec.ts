// Friendly addresses: Cloudflare tokens, shared domains and a server's names. The panel is
// real for what needs no Cloudflare; the answers only Cloudflare could give are the test's.
import type { Page } from '@playwright/test';
import {
	expectNoSeriousViolations,
	expectNoSidewaysScrolling,
	notFoundHeading
} from './support/fixtures';
import { mockApi, uuid } from './support/mock';
import { expect, soon, test } from './support/panel';

const dialog = (page: Page) => page.getByRole('dialog').or(page.getByRole('alertdialog'));
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const names = (page: Page) =>
	page.getByRole('list', { name: 'Friendly addresses' }).getByRole('listitem');

const credential = {
	id: uuid(1),
	name: 'Main',
	last_four: 'wxyz',
	tested_at: new Date().toISOString(),
	problem: null
};
const zones = [{ zone_id: 'z1', domain: 'example.com' }];

test('the panel’s tokens are kept and a domain is shared', async ({ page, fleet }) => {
	void fleet;
	await page.goto('/admin/integrations');
	await expect(page.getByText('No Cloudflare tokens yet.')).toBeVisible();

	// The panel refuses a global key itself, without asking Cloudflare.
	await button(page, 'Add token').click();
	await dialog(page).getByLabel('Name').fill('Main');
	await dialog(page)
		.getByLabel('API token')
		.fill(`cfk_${'a'.repeat(40)}`);
	await dialog(page).getByRole('button', { name: 'Add token' }).click();
	await expect(dialog(page)).toContainText('global key');
	await expect(dialog(page).getByLabel('API token')).toHaveValue('');
	await page.keyboard.press('Escape');

	let tokens: object[] = [];
	let shared: Record<string, unknown>[] = [];
	const asked = await mockApi(
		page,
		/^\/admin\/(dns-credentials|domains)/,
		({ method, path, body }) => {
			if (path.endsWith('/zones')) return [200, zones];
			if (path.endsWith('/test')) return [200, { ...credential, problem: 'Cloudflare says no.' }];
			if (path.startsWith('/admin/dns-credentials')) {
				if (method === 'GET') return [200, tokens];
				tokens = [credential];
				return [201, credential];
			}
			if (method === 'GET') return [200, shared];
			if (method === 'DELETE') return [409, 'conflict'];
			shared = [
				{
					id: uuid(2),
					domain: 'example.com',
					credential_id: uuid(1),
					enabled: true,
					used: 0,
					...shared[0],
					...(body as object)
				}
			];
			return [method === 'POST' ? 201 : 200, shared[0]];
		}
	);
	await page.reload();
	await button(page, 'Add token').click();
	await dialog(page).getByLabel('Name').fill('Main');
	await dialog(page).getByLabel('API token').fill('token-that-is-long-enough');
	await dialog(page).getByRole('button', { name: 'Add token' }).click();
	await expect(page.getByText('Ends in wxyz.')).toBeVisible();
	await expect(page.locator('body')).not.toContainText('token-that-is-long-enough');
	await button(page, 'Test Main').click();
	await expect(page.getByText('Cloudflare says no.')).toBeVisible();

	await button(page, 'Share a domain').click();
	await expect(dialog(page).getByLabel('Domain at Cloudflare')).toHaveValue('z1');
	await dialog(page).getByLabel('Reserved names').fill('shop, vote');
	await dialog(page).getByRole('button', { name: 'Share domain' }).click();
	await expect(page.getByText('Also reserved: shop, vote')).toBeVisible();
	expect(asked.findLast((one) => one.method === 'POST')!.body).toEqual({
		credential_id: uuid(1),
		zone_id: 'z1',
		per_server: 1,
		reserved: ['shop', 'vote']
	});
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await page.getByRole('switch', { name: 'example.com takes new names' }).click();
	await expect(page.getByText('Takes no new names.')).toBeVisible();
	await button(page, 'Remove example.com').click();
	await dialog(page).getByRole('button', { name: 'Remove domain' }).click();
	await expect(dialog(page)).toContainText('Servers still have names on it.');
});

test('a server is given an address, which is watched until it is there', async ({
	page,
	fleet
}) => {
	const server = await fleet.running();
	let items: Record<string, unknown>[] = [];
	let looks = 0;
	const asked = await mockApi(page, /\/domains(\/|$)|\/zones$/, ({ method, path, body }) => {
		if (path.endsWith('/zones')) return [200, zones];
		if (method === 'DELETE') {
			items = [];
			return [204];
		}
		if (method === 'POST') {
			const made = body as Record<string, string>;
			if (made.name === 'taken') return [409, 'name_taken'];
			items = [
				{
					id: uuid(3),
					hostname: 'smp.example.com',
					address: 'smp.example.com',
					kind: made.kind,
					target: made.target ?? null,
					shared: !!made.domain_id,
					status: 'updating',
					problem: null,
					created_by: null
				}
			];
			return [201, items[0]];
		}
		// Done by the second look after it was made.
		if (items.length > 0 && ++looks > 1) items = [{ ...items[0], status: 'active' }];
		return [
			200,
			{
				items,
				shared: [{ id: uuid(2), domain: 'example.com', used: items.length, limit: 1 }],
				own: [{ id: uuid(1), name: 'Mine' }]
			}
		];
	});

	await page.goto(`/servers/${server.id}/network`);
	await expect(page.getByText('No friendly address yet.')).toBeVisible(soon);
	await expect(page.getByText('shows the node’s IP address to everyone')).toBeVisible();

	await button(page, 'Add address').click();
	await dialog(page).getByLabel('Name').fill('taken');
	await dialog(page).getByRole('button', { name: 'Add address' }).click();
	await expect(dialog(page)).toContainText('That name is taken.');
	await dialog(page).getByLabel('Name').fill('smp');
	await dialog(page).getByRole('button', { name: 'Add address' }).click();
	await expect(names(page)).toContainText('Updating');
	await expect(names(page)).toContainText('Active', soon);
	const posted = () => asked.findLast((one) => one.method === 'POST')!.body;
	expect(posted()).toMatchObject({ domain_id: uuid(2), name: 'smp' });
	await expect(button(page, 'Copy smp.example.com')).toBeVisible();
	await expectNoSidewaysScrolling(page);
	await expectNoSeriousViolations(page);

	await button(page, 'Remove smp.example.com').press('Enter');
	await dialog(page).getByRole('button', { name: 'Remove address' }).click();
	await expect(page.getByText('No friendly address yet.')).toBeVisible();

	// On their own domain the person says where it leads.
	await button(page, 'Add address').click();
	await dialog(page).getByLabel('Domain', { exact: true }).selectOption({ label: 'Mine' });
	await expect(dialog(page).getByLabel('Domain at Cloudflare')).toHaveValue('z1');
	await dialog(page).getByLabel('Target').fill('198.51.100.7');
	await dialog(page).getByRole('button', { name: 'Add address' }).click();
	await expect(names(page)).toContainText('Leads to 198.51.100.7');
	expect(posted()).toMatchObject({ credential_id: uuid(1), zone_id: 'z1', name: '' });
});

test('someone who may only look is offered nothing to change', async ({ fleet, another }) => {
	const server = await fleet.running();
	const login = fleet.user();
	await fleet.share(server, login, ['network.read']);
	const theirs = await another(login);
	await theirs.goto(`/servers/${server.id}/network`);
	await expect(theirs.getByText('No friendly address yet.')).toBeVisible(soon);
	await expect(button(theirs, 'Add address')).toHaveCount(0);
	await theirs.goto('/admin/integrations');
	await expect(notFoundHeading(theirs)).toBeVisible();
});
