// SFTP access held in memory, standing in for the panel. Nothing is sent anywhere.
import type { SftpApi } from '#lib/api/files.js';
import type { Failure, Result } from '#lib/api/panel.js';

/** What the sample takes for the account's own password. */
const ACCOUNT_PASSWORD = 'correct horse battery';

const ok = <T>(data: T): Result<T> => ({ ok: true, data });
const wait = (ms = 250) => new Promise((done) => setTimeout(done, ms));

function failure(
	status: number,
	code: Failure['code'],
	message: string,
	fields: Record<string, string> = {}
): Failure {
	return { ok: false, status, code, message, fields };
}

export function sampleSftp(variant: string | null): SftpApi {
	let since: string | null =
		variant === 'none' ? null : new Date(Date.now() - 3 * 86_400_000).toISOString();

	/** What the states `limited` and `unknown` answer to anything that makes a password. */
	function refusal(): Failure | undefined {
		if (variant === 'limited') {
			return failure(429, 'rate_limited', 'Too many new passwords. Try again in 9 minutes.');
		}
		if (variant === 'unknown') {
			return failure(0, 'unreachable', 'The connection broke off.');
		}
		return undefined;
	}

	return {
		async sftp() {
			if (variant === 'loading') return new Promise(() => {});
			await wait();
			if (variant === 'error') {
				return failure(503, 'unavailable', 'The panel ran into a problem. Try again in a moment.');
			}
			return ok({
				host: '203.0.113.10',
				port: variant === 'no-sftp' ? null : 2022,
				username: 'sin.9f2c41ab07de',
				host_key_fingerprint:
					variant === 'no-sftp' ? null : 'SHA256:pZ1q8mVx0c2nQ7w4Ls9eRkT6uYbHfJd3aGiOoP5sXvM',
				password_created_at: since
			});
		},

		async createPassword() {
			// `slow` leaves time to try to leave the page.
			await wait(variant === 'slow' ? 60_000 : 250);
			const refused = refusal();
			if (refused) return refused;
			since = new Date().toISOString();
			return ok({ password: 'k3Fv9QmT2xLpA7dRz4NcW8sYbH6jE1uG' });
		},

		async setPassword(password) {
			await wait();
			if (variant === 'refused' || password === ACCOUNT_PASSWORD) {
				return failure(422, 'validation_failed', 'The request is not valid.', {
					password: 'Choose another password than the one of your account.'
				});
			}
			const refused = refusal();
			if (refused) return refused;
			since = new Date().toISOString();
			return ok(undefined);
		},

		async deletePassword() {
			await wait();
			since = null;
			return ok(undefined);
		}
	};
}
