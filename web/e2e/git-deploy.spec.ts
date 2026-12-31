// Git deploy's page as it ships, used with the keyboard. The extension is installed and its frame
// is the real one. Its calls are MOCKED with `page.route`, as the panel under test may not reach a
// Git server on this machine; what the panel does with them is tested in tests/api/git.rs.
import type { Locator, Page } from '@playwright/test';
import { expect, soon } from './support/panel';
import { test } from './support/templates';

const hostKey = 'SHA256:ohD8VZEXGWo6Ez8GSEJQ9WpafgLFsOfLOtGGQCQo6Og';
const publicKey = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJfakefakefakefakefakefakefakefakefakefake';
const secret = 'only-shown-once-Zr4kq9xWv2';
const commit = '1f0c9a4b7d2e8a6c5b3f0e9d8c7b6a5f4e3d2c1b';
const hook = { url: 'https://panel.example/api/v1/hooks/git/link-1', secret };
const none = { added: 0, changed: 0, removed: 0, edited: 0, left_out: 0 };
const seen = {
	commit,
	subject: 'Stack sizes for the new wipe',
	author: 'Ada',
	at: '2026-05-01T12:00:00Z',
	added: ['oxide/plugins/StackSize.cs'],
	changed: ['oxide/config/StackSize.json'],
	removed: [],
	edited: ['oxide/config/a-rather-long-name-that-has-to-wrap-on-a-narrow-screen.json'],
	left_out: [{ path: 'data/world.bin', reason: 'lfs' }],
	more: none,
	digest: 'a'.repeat(64)
};

/** Answers the page's calls as the panel would, and keeps what was asked. */
async function panelSide(page: Page) {
	let link: Record<string, unknown> | null = null;
	const asked: string[] = [];
	let looks = 0;
	let deploys = 0;
	await page.route('**/extensions/git-deploy/call', async (route) => {
		const { method, input } = route.request().postDataJSON();
		asked.push(method);
		const answer = (result: unknown) => route.fulfill({ json: { result } });
		if (method === 'list') {
			const can = { write: true, deploy: true, restart: true, command: true };
			return answer({ links: link ? [link] : [], can });
		}
		if (method === 'save') {
			link = {
				after: null,
				...input.link,
				id: 'link-1',
				public_key: publicKey,
				host_key: hostKey,
				host_confirmed: false,
				commit: null,
				deployed_at: null,
				waiting: null,
				problem: null
			};
			return answer({ ...link, hook });
		}
		if (method === 'confirm_host') {
			expect(input).toEqual({ id: 'link-1', host_key: hostKey });
			link = { ...link, host_confirmed: true };
			return answer(link);
		}
		// Each look takes the panel longer than one call may wait.
		if (method === 'preview') return answer(++looks % 2 ? { working: true } : seen);
		if (method === 'deploy') {
			expect(input).toEqual({ id: 'link-1', digest: seen.digest });
			if (++deploys === 1) {
				return route.fulfill({
					status: 409,
					contentType: 'application/problem+json',
					body: JSON.stringify({
						title: 'Conflict',
						status: 409,
						code: 'conflict',
						detail: 'The repository or the files have changed since you looked. Look again.'
					})
				});
			}
			link = { ...link, commit, deployed_at: '2026-05-01T12:05:00Z' };
			return answer('0197a000-0000-7000-8000-000000000001');
		}
		return route.fulfill({ status: 500 });
	});
	return asked;
}

/** Presses a button as someone without a pointer would: focus on it, then Enter. */
async function press(button: Locator) {
	await expect(button).toBeVisible(soon);
	await button.focus();
	await expect(button).toBeFocused();
	await button.press('Enter');
}

test('a repository is linked, its host confirmed, looked at and deployed by keyboard', async ({
	page,
	fleet
}, info) => {
	const problems: string[] = [];
	page.on('console', (message) => {
		if (/content security policy|cors/i.test(message.text())) problems.push(message.text());
	});
	const server = await fleet.running();
	const asked = await panelSide(page);

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Git deploy' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Git deploy turned on' })).toBeChecked(soon);

	try {
		await page.goto(`/servers/${server.id}/extensions/git-deploy`);
		const git = page.frameLocator('main iframe');
		await expect(git.getByText('No repository is linked.')).toBeVisible(soon);

		await press(git.getByRole('button', { name: 'Link a repository' }));
		const address = git.getByLabel('Repository address');
		await expect(address).toBeFocused();
		await page.keyboard.type('git@git.example.com:me/plugins.git');
		// From the address, Tab reaches the next field, and Enter saves.
		await page.keyboard.press('Tab');
		await expect(git.getByLabel('Branch')).toBeFocused();
		await page.keyboard.press('Enter');

		// The secret is shown once, with the focus on it.
		await expect(git.getByRole('heading', { name: 'Webhook' })).toBeFocused(soon);
		await expect(git.getByLabel('Secret', { exact: true })).toHaveValue(secret);
		await expect(git.getByLabel('Address', { exact: true })).toHaveValue(hook.url);
		await info.attach('secret', { body: await page.screenshot({ fullPage: true }) });
		await press(git.getByRole('button', { name: 'I have copied it' }));
		await expect(git.getByRole('heading', { name: 'Webhook' })).toBeHidden();
		await expect(git.getByLabel('Secret', { exact: true })).toHaveValue('');

		await expect(git.getByText('Host not confirmed')).toBeVisible();
		await expect(git.getByText(hostKey)).toBeVisible();
		await expect(git.getByLabel(/Deploy key/)).toHaveValue(publicKey);
		await press(git.getByRole('button', { name: 'Confirm the host key' }));
		await expect(git.getByRole('status')).toHaveText('The host key is confirmed.', soon);
		await expect(git.getByText('Not deployed')).toBeVisible();

		await press(git.getByRole('button', { name: 'Look for changes' }));
		const preview = git.getByRole('region', { name: 'What a deploy would change' });
		await expect(preview).toBeVisible(soon);
		await expect(preview.getByRole('heading', { name: seen.subject })).toBeFocused();
		await expect(preview).toContainText(seen.edited[0]!);
		await expect(preview).toContainText('data/world.bin (stored with Git LFS)');
		expect(asked.filter((method) => method === 'preview')).toHaveLength(2);

		// What changed since the look is not deployed: the look is gone and the reason said.
		await press(preview.getByRole('button', { name: 'Back up and deploy' }));
		await expect(git.getByRole('alert')).toContainText('changed since you looked', soon);
		await expect(preview).toBeHidden();

		await press(git.getByRole('button', { name: 'Look for changes' }));
		await expect(preview).toBeVisible(soon);

		for (const theme of ['light', 'dark']) {
			await page.evaluate((chosen) => localStorage.setItem('kurogane:theme', chosen), theme);
			await page.setViewportSize({ width: 360, height: 800 });
			await page.reload();
			await press(git.getByRole('button', { name: 'Look for changes' }));
			await expect(preview).toBeVisible(soon);
			await expect(git.getByText(secret)).toHaveCount(0);
			const wider = await git
				.locator('html')
				.evaluate((root) => root.scrollWidth - root.clientWidth);
			expect(wider).toBe(0);
			await info.attach(`preview-${theme}`, {
				body: await page.screenshot({ fullPage: true })
			});
			await press(git.getByRole('button', { name: 'Edit' }));
			await expect(address).toBeFocused();
			await info.attach(`editor-${theme}`, { body: await page.screenshot({ fullPage: true }) });
			await page.keyboard.press('Escape');
			await expect(address).toBeHidden();
		}

		await press(preview.getByRole('button', { name: 'Back up and deploy' }));
		await expect(git.getByRole('status')).toContainText('The deploy has begun', soon);
		await expect(git.getByText('Deployed', { exact: true }).first()).toBeVisible();
		await expect(git.getByText(commit.slice(0, 7))).toBeVisible();
		await info.attach('deployed', { body: await page.screenshot({ fullPage: true }) });
		expect(problems).toEqual([]);
	} finally {
		await fleet.delete('/admin/extensions/git-deploy');
	}
});
