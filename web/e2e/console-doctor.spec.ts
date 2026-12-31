// The package that ships with the panel, installed and used with nothing mocked: the panel finds
// the phrase in what the node prints, the module keeps it, and a click changes the image.
import { expect, soon, test } from './support/panel';

const error =
	'java.lang.UnsupportedClassVersionError: Plugin has been compiled by a more recent version ' +
	'of the Java Runtime (class file version 65.0), this version of the Java Runtime only ' +
	'recognizes class file versions up to 61.0';

test('Console doctor offers the image with the right Java', async ({ page, fleet, another }) => {
	const server = await fleet.running();
	const startup = () => fleet.get(`/servers/${server.id}/startup`);
	const images: { label: string; image: string }[] = (await startup()).images;
	const image = (label: string) => images.find((one) => one.label === label)!.image;
	const changed = await page.request.patch(
		`${fleet.panel.url}/api/v1/servers/${server.id}/startup`,
		{ headers: { origin: fleet.panel.url }, data: { image: image('Java 17') } }
	);
	expect(changed.status(), await changed.text()).toBe(200);
	const member = fleet.user();
	await fleet.share(server, member, ['console.read']);

	await page.goto('/admin/extensions');
	await page.getByRole('button', { name: 'Install Console doctor' }).click();
	await page.getByRole('button', { name: 'Approve and install' }).click();
	await expect(page.getByRole('switch', { name: 'Console doctor turned on' })).toBeChecked(soon);

	try {
		await page.goto(`/servers/${server.id}`);
		const frame = page.getByTestId('console-extensions').locator('iframe');
		// Without a finding the row takes no room.
		await expect(frame).toHaveCSS('height', '0px', soon);
		await expect(page.getByTestId('console-extensions')).toHaveCSS('display', 'contents');

		server.node.fake.say(server.id, `<Steve> ${error}`, `[12:00:00 ERROR]: ${error}`);
		// Asked on load, and every 15 s.
		await page.reload();
		const row = page.getByTestId('console-extensions').frameLocator('iframe');
		await expect(row.getByText('Java is too old')).toBeVisible(soon);

		const theirs = await another(member);
		await theirs.goto(`${fleet.panel.url}/servers/${server.id}`);
		const read = theirs.getByTestId('console-extensions').frameLocator('iframe');
		await expect(read.getByText('Java is too old')).toBeVisible(soon);
		await expect(read.getByRole('button')).toHaveCount(0);

		expect((await startup()).image).toBe(image('Java 17'));
		await row.getByRole('button', { name: 'Switch to Java 21' }).click();
		await expect(row.getByRole('button', { name: 'Restart now' })).toBeVisible(soon);
		expect((await startup()).image).toBe(image('Java 21'));

		await row.getByRole('button', { name: 'Dismiss' }).click();
		await expect(frame).toHaveCSS('height', '0px', soon);
	} finally {
		// The other tests of this worker expect a panel without extensions.
		await fleet.delete('/admin/extensions/console-doctor');
	}
});
