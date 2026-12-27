import { api, type Problem, type SessionInfo, type User } from '#lib/api/client.js';

type Fetch = typeof globalThis.fetch;

// A panel that accepts the connection and never answers counts as unreachable.
const TIMEOUT_MS = 10_000;

export type SessionCheck =
	{ status: 'signed-in'; user: User } | { status: 'signed-out' } | { status: 'unreachable' };

/**
 * Asks the panel who is signed in. Only a `401` means signed out; a network failure, a
 * timeout, a server error or an answer that is not the panel's all mean it cannot be reached.
 */
export async function checkSession(fetch: Fetch): Promise<SessionCheck> {
	try {
		const { data, response } = await api.GET('/api/v1/auth/session', {
			fetch,
			signal: AbortSignal.timeout(TIMEOUT_MS)
		});
		if (data?.user?.username) return { status: 'signed-in', user: data.user };
		if (response.status === 401) return { status: 'signed-out' };
		return { status: 'unreachable' };
	} catch {
		return { status: 'unreachable' };
	}
}

export type SignInField = 'login' | 'password';

export type SignInResult =
	| { ok: true; session: SessionInfo }
	| { ok: false; message: string; fields: Partial<Record<SignInField, string>> };

const UNREACHABLE = 'Cannot reach the panel. Check your connection and try again.';
const SERVER_PROBLEM = 'The panel ran into a problem. Try again in a moment.';

export async function signIn(login: string, password: string): Promise<SignInResult> {
	let error: Problem | string | undefined;
	let response: Response;
	try {
		const result = await api.POST('/api/v1/auth/login', {
			body: { login, password },
			signal: AbortSignal.timeout(TIMEOUT_MS)
		});
		if (result.data?.user?.username) return { ok: true, session: result.data };
		error = result.error;
		response = result.response;
	} catch {
		return failure(UNREACHABLE);
	}

	// A proxy's error page is text, not a problem document.
	const problem = typeof error === 'object' ? error : undefined;

	if (response.status >= 500 || response.ok) return failure(SERVER_PROBLEM);

	switch (problem?.code) {
		case 'invalid_credentials':
			return failure('Wrong username, email or password.');
		case 'rate_limited':
			return failure(
				`Too many sign-in attempts. Try again ${waitInWords(response.headers.get('Retry-After'))}.`
			);
		case 'validation_failed': {
			const fields: Partial<Record<SignInField, string>> = {};
			const other: string[] = [];
			for (const { field, message } of problem.errors ?? []) {
				if (field === 'login' || field === 'password') fields[field] ??= message;
				else other.push(message);
			}
			const named = Object.keys(fields).length > 0;
			const summary = named ? 'Check the fields below.' : problem.detail;
			return { ok: false, message: [summary, ...other].join(' '), fields };
		}
	}

	if (response.status === 401) return failure('Wrong username, email or password.');
	if (response.status === 429) {
		return failure(
			`Too many sign-in attempts. Try again ${waitInWords(response.headers.get('Retry-After'))}.`
		);
	}
	return failure(
		problem?.detail || 'The panel refused this sign-in. Reload the page and try again.'
	);
}

function failure(message: string): SignInResult {
	return { ok: false, message, fields: {} };
}

/** Ends the session. Returns false when the panel did not confirm it. */
export async function signOut(): Promise<boolean> {
	try {
		const { response } = await api.POST('/api/v1/auth/logout', {
			signal: AbortSignal.timeout(TIMEOUT_MS)
		});
		return response.ok;
	} catch {
		return false;
	}
}

/** Turns a `Retry-After` header, in seconds or as a date, into "in 5 minutes". */
export function waitInWords(retryAfter: string | null, now: number = Date.now()): string {
	const text = retryAfter?.trim() ?? '';
	let seconds = /^\d+$/.test(text) ? Number(text) : (Date.parse(text) - now) / 1000;
	if (!Number.isFinite(seconds)) return 'later';
	seconds = Math.ceil(seconds);
	if (seconds <= 1) return 'in a moment';
	if (seconds < 60) return `in ${seconds} seconds`;
	const minutes = Math.ceil(seconds / 60);
	if (minutes < 60) return minutes === 1 ? 'in 1 minute' : `in ${minutes} minutes`;
	const hours = Math.ceil(minutes / 60);
	return hours === 1 ? 'in 1 hour' : `in ${hours} hours`;
}
