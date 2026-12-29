// Two-factor as a person's authenticator app does it, and the sessions it gets them.
import { createHmac, randomInt } from 'node:crypto';
import { expect, type Page } from '@playwright/test';
import { password, sessionCookieName } from './env';

const STEP_SECONDS = 30;
/** How far from the start or end of a step the clock must be, so that both sides agree on it. */
const MARGIN_SECONDS = 5;
const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';

function fromBase32(text: string): Buffer {
	const bytes: number[] = [];
	let value = 0;
	let bits = 0;
	for (const letter of text.replace(/\s/g, '')) {
		value = ((value << 5) | alphabet.indexOf(letter)) & 0xfff;
		bits += 5;
		if (bits >= 8) {
			bits -= 8;
			bytes.push((value >> bits) & 0xff);
		}
	}
	return Buffer.from(bytes);
}

/** The code of RFC 6238 for one 30 second step: SHA-1, 6 digits. */
function totp(secret: string, step: number): string {
	const counter = Buffer.alloc(8);
	counter.writeBigUInt64BE(BigInt(step));
	const mac = createHmac('sha1', fromBase32(secret)).update(counter).digest();
	const number = mac.readUInt32BE((mac[mac.length - 1] ?? 0) & 0xf) & 0x7fffffff;
	return String(number % 1_000_000).padStart(6, '0');
}

export class Authenticator {
	/** The latest step a code was taken from. The panel takes none that is not later. */
	private spent = 0;
	/** The last code given out, which the panel takes once only. */
	used = '';

	constructor(private readonly secret: string) {}

	/** A code the panel has not had from this account. Waits for one where there is none yet. */
	async code(): Promise<string> {
		for (;;) {
			const at = Date.now() / 1000;
			const now = Math.floor(at / STEP_SECONDS);
			const into = at % STEP_SECONDS;
			// The panel takes the step before and after its own too.
			const first = STEP_SECONDS - into > MARGIN_SECONDS ? now - 1 : now;
			const last = into > MARGIN_SECONDS ? now + 1 : now;
			const step = Math.max(this.spent + 1, first);
			if (step <= last) {
				this.spent = step;
				this.used = totp(this.secret, step);
				return this.used;
			}
			await new Promise((resolve) => setTimeout(resolve, 500));
		}
	}

	/** Six digits that are no code of this account now. */
	wrongCode(): string {
		const now = Math.floor(Date.now() / 1000 / STEP_SECONDS);
		const right = [-2, -1, 0, 1, 2].map((offset) => totp(this.secret, now + offset));
		return ['000000', '111111', '222222', '333333', '444444', '555555'].find(
			(code) => !right.includes(code)
		) as string;
	}
}

export interface Enrolment {
	app: Authenticator;
	recoveryCodes: string[];
	/** The value of the session cookie that the person set two-factor up in. */
	session: string;
}

/** Sets two-factor up for an account that has none, as the person would, through the API. */
export async function enrol(url: string, login: string): Promise<Enrolment> {
	const address = `10.${randomInt(256)}.${randomInt(256)}.${randomInt(1, 255)}`;
	let session = '';
	const post = async (path: string, body: unknown) => {
		const reply = await fetch(`${url}/api/v1${path}`, {
			method: 'POST',
			headers: {
				'content-type': 'application/json',
				origin: url,
				'x-forwarded-for': address,
				...(session && { cookie: `${sessionCookieName}=${session}` })
			},
			body: JSON.stringify(body)
		});
		const text = await reply.text();
		if (!reply.ok) throw new Error(`POST ${path} for ${login}: ${reply.status} ${text}`);
		const cookie = reply.headers
			.getSetCookie()
			.find((line) => line.startsWith(`${sessionCookieName}=`));
		if (cookie) session = cookie.slice(sessionCookieName.length + 1, cookie.indexOf(';'));
		return JSON.parse(text);
	};
	await post('/auth/login', { login, password });
	const { secret } = await post('/account/two-factor/setup', { password });
	const app = new Authenticator(secret);
	const { codes } = await post('/account/two-factor/enable', { code: await app.code() });
	return { app, recoveryCodes: codes, session };
}

/** Signs the page's browser in with a session that exists already. */
export async function useSession(page: Page, session: string): Promise<void> {
	await page.context().addCookies([
		{
			name: sessionCookieName,
			value: session,
			domain: 'localhost',
			path: '/',
			secure: true,
			httpOnly: true,
			sameSite: 'Lax'
		}
	]);
}

/** Goes through the setup that the panel asks for, as far as the recovery codes. */
export async function setUpTwoFactor(
	page: Page
): Promise<{ app: Authenticator; codes: string[] }> {
	const title = (name: string) => page.getByRole('heading', { level: 1, name });
	await expect(title('Set up two-factor')).toBeVisible();
	await page.getByLabel('Password', { exact: true }).fill(password);
	await page.getByRole('button', { name: 'Continue', exact: true }).click();
	const key = page.getByRole('button', { name: 'Copy key' }).locator('..').locator('code');
	const app = new Authenticator(await key.innerText());
	await page.getByLabel('Code from the app').fill(await app.code());
	await page.getByRole('button', { name: 'Turn on two-factor' }).click();
	await expect(title('Save your recovery codes')).toBeVisible();
	const list = page.getByRole('list', { name: 'Recovery codes' });
	return { app, codes: await list.getByRole('listitem').allInnerTexts() };
}

export const savedCodes = (page: Page) =>
	page.getByRole('checkbox', { name: 'I have saved these codes' });
export const continueButton = (page: Page) =>
	page.getByRole('button', { name: 'Continue to Kurogane' });
