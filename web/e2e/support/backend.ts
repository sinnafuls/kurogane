import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { password } from './env';

/** Set by the global setup, and inherited by the test workers. */
function fromSetup(name: 'KUROGANE_E2E_BIN' | 'KUROGANE_E2E_DATABASE_URL'): string {
	const value = process.env[name];
	if (!value) throw new Error(`${name} is not set: the global setup did not run`);
	return value;
}

export function psql(url: string, sql: string): string {
	const run = spawnSync('psql', [url, '-X', '-v', 'ON_ERROR_STOP=1', '-Atqc', sql], {
		encoding: 'utf8',
		timeout: 60_000
	});
	if (run.error) throw new Error(`psql could not run (is it on the PATH?): ${run.error.message}`);
	if (run.status !== 0) throw new Error(`psql failed: ${run.stderr}`);
	return run.stdout.trim();
}

/** Creates an account with the real admin command, on the shared panel unless one is named. */
export function createAdmin(
	username: string,
	databaseUrl = fromSetup('KUROGANE_E2E_DATABASE_URL')
): void {
	const run = spawnSync(
		fromSetup('KUROGANE_E2E_BIN'),
		[
			'admin',
			'create',
			'--username',
			username,
			'--email',
			`${username}@example.test`,
			'--password-stdin'
		],
		{
			env: { ...process.env, DATABASE_URL: databaseUrl },
			input: `${password}\n`,
			encoding: 'utf8',
			timeout: 60_000
		}
	);
	if (run.status !== 0) {
		const reason = run.error?.message ?? run.stderr;
		throw new Error(`kurogane admin create failed (exit ${run.status}): ${reason}`);
	}
}

/** Moves the session with this cookie value eight days into the past. */
export function expireSession(token: string): void {
	const hash = createHash('sha256').update(token).digest('hex');
	const updated = psql(
		fromSetup('KUROGANE_E2E_DATABASE_URL'),
		`WITH moved AS (UPDATE sessions SET
			created_at = created_at - interval '8 days',
			last_seen_at = last_seen_at - interval '8 days',
			expires_at = expires_at - interval '8 days'
			WHERE token_hash = decode('${hash}', 'hex') RETURNING 1)
		SELECT count(*) FROM moved`
	);
	if (updated !== '1') throw new Error(`expected to expire one session, not ${updated}`);
}
