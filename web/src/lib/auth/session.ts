import { api, type Problem, type SessionInfo, type User } from '#lib/api/client.js';

type Fetch = typeof globalThis.fetch;

// A panel that accepts the connection and never answers counts as unreachable.
const TIMEOUT_MS = 10_000;

/** The session as the panel answers it. The generated schema does not have the flag yet. */
type Session = SessionInfo & { two_factor_setup_required?: boolean };

export type SessionCheck =
	| { status: 'signed-in'; user: User; setupRequired: boolean }
	| { status: 'signed-out' }
	| { status: 'unreachable' };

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
		if (data?.user?.username) {
			const setupRequired = (data as Session).two_factor_setup_required === true;
			return { status: 'signed-in', user: data.user, setupRequired };
		}
		if (response.status === 401) return { status: 'signed-out' };
		return { status: 'unreachable' };
	} catch {
		return { status: 'unreachable' };
	}
}

export type SignInField = 'login' | 'password' | 'code';

export type SignInResult =
	| { ok: true; session: SessionInfo; setupRequired: boolean }
	/** The password was right and the account has two-factor on: ask for a code and send all three. */
	| { ok: false; codeRequired: true }
	| {
			ok: false;
			codeRequired?: false;
			message: string;
			fields: Partial<Record<SignInField, string>>;
			/** The name or password is what was refused, so a code step starts over. */
			credentials?: true;
	  };

export type SignIn = (login: string, password: string, code?: string) => Promise<SignInResult>;

const UNREACHABLE = 'Cannot reach the panel. Check your connection and try again.';
const SERVER_PROBLEM = 'The panel ran into a problem. Try again in a moment.';

/**
 * Signs in. `code` is six digits from an authenticator app or a recovery code. The panel keeps
 * nothing between the two steps, so the name and password are sent again with it.
 */
export async function signIn(
	login: string,
	password: string,
	code?: string
): Promise<SignInResult> {
	let error: Problem | string | undefined;
	let response: Response;
	const body: { login: string; password: string; code?: string } = { login, password };
	if (code) body.code = code;
	try {
		const result = await api.POST('/api/v1/auth/login', {
			body,
			signal: AbortSignal.timeout(TIMEOUT_MS)
		});
		if (result.data?.user?.username) {
			const setupRequired = (result.data as Session).two_factor_setup_required === true;
			return { ok: true, session: result.data, setupRequired };
		}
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
			return wrongCredentials();
		case 'two_factor_required':
			return { ok: false, codeRequired: true };
		case 'invalid_code':
			return {
				ok: false,
				message: '',
				fields: { code: 'That code is not right, or it was used already.' }
			};
		case 'rate_limited':
			return failure(
				`Too many sign-in attempts. Try again ${waitInWords(response.headers.get('Retry-After'))}.`
			);
		case 'validation_failed': {
			const fields: Partial<Record<SignInField, string>> = {};
			const other: string[] = [];
			for (const { field, message } of problem.errors ?? []) {
				if (field === 'login' || field === 'password' || field === 'code') {
					fields[field] ??= message;
				} else other.push(message);
			}
			const named = Object.keys(fields).length > 0;
			const summary = named ? 'Check the fields below.' : problem.detail;
			return { ok: false, message: [summary, ...other].join(' '), fields };
		}
	}

	if (response.status === 401) return wrongCredentials();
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

function wrongCredentials(): SignInResult {
	return {
		ok: false,
		message: 'Wrong username, email or password.',
		fields: {},
		credentials: true
	};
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
