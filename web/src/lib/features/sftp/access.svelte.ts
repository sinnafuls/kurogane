// A person's SFTP access to one server: what to connect to, and their password for it. A password
// is held only here, in memory.
import type { SftpApi, SftpDetails } from '#lib/api/files.js';
import type { Failure, Result } from '#lib/api/panel.js';

export const MIN_PASSWORD = 12;
export const MAX_PASSWORD = 128;

/** What the panel would refuse about a chosen password, in its words. It is never trimmed. */
export function passwordProblem(password: string): string | undefined {
	if (!/^[ -~]*$/.test(password)) {
		return 'Use only unaccented letters, digits, spaces and common symbols.';
	}
	if (password.length < MIN_PASSWORD) return `Use at least ${MIN_PASSWORD} characters.`;
	if (password.length > MAX_PASSWORD) return `Use at most ${MAX_PASSWORD} characters.`;
	return undefined;
}

/** No answer, or one that does not say: the panel may have done it all the same. */
const unknown = (failure: Failure) => failure.status < 300 || failure.status >= 500;

interface Options {
	/** Calls of a `FilesApi` are enough for all but `set`. */
	api: () => Omit<SftpApi, 'setPassword'> & Partial<Pick<SftpApi, 'setPassword'>>;
	/** Buttons replace one another, so focus is put on the next one by hand. */
	focus: (selector: string) => Promise<void>;
	onFailure: (failure: Failure) => void;
}

export class SftpAccess {
	details = $state.raw<SftpDetails>();
	/** A generated password. The panel cannot show it again. */
	password = $state('');
	confirming = $state<'replace' | 'delete' | 'set'>();
	pending = $state(false);
	/** While a password is being made it must not be left: it is shown once, in that answer. */
	making = $state(false);
	message = $state('');
	/** Why the details could not be loaded. */
	loadFailure = $state.raw<Failure>();

	/** Changes with `reset`, so that an answer that comes too late is dropped. */
	#generation = 0;
	readonly #options: Options;

	constructor(options: Options) {
		this.#options = options;
	}

	readonly rows = $derived.by(() => {
		const details = this.details;
		if (!details) return [];
		return [
			{ label: 'Host', value: details.host },
			{ label: 'Port', value: details.port === null ? null : String(details.port) },
			{ label: 'Username', value: details.username },
			{ label: 'Host key fingerprint', value: details.host_key_fingerprint }
		];
	});

	/** Forgets everything, the generated password included. */
	reset(): void {
		this.#generation += 1;
		this.details = undefined;
		this.loadFailure = undefined;
		this.password = '';
		this.confirming = undefined;
		this.pending = false;
		this.making = false;
		this.message = '';
	}

	#failed(failure: Failure): void {
		this.message = failure.message;
		this.#options.onFailure(failure);
	}

	async load(): Promise<void> {
		const generation = this.#generation;
		this.message = '';
		this.loadFailure = undefined;
		const result = await this.#options.api().sftp();
		if (generation !== this.#generation) return;
		if (result.ok) this.details = result.data;
		else {
			this.loadFailure = result;
			this.#failed(result);
		}
	}

	async ask(what: 'replace' | 'delete' | 'set'): Promise<void> {
		this.confirming = what;
		await this.#options.focus('[data-focus="cancel"]');
	}

	async cancel(): Promise<void> {
		const what = this.confirming;
		this.confirming = undefined;
		await this.#options.focus(`[data-focus="${what}"]`);
	}

	#made(): void {
		if (this.details) {
			this.details = { ...this.details, password_created_at: new Date().toISOString() };
		}
	}

	async make(): Promise<void> {
		const generation = this.#generation;
		const replacing = Boolean(this.details?.password_created_at);
		this.pending = true;
		this.making = true;
		this.message = '';
		const result = await this.#options.api().createPassword();
		if (generation !== this.#generation) return;
		this.pending = false;
		this.making = false;
		this.confirming = undefined;
		if (!result.ok) {
			this.#failed(result);
			if (unknown(result)) {
				this.message = `The panel did not confirm it. Your password may have been ${
					replacing ? 'replaced' : 'made'
				}, so make a new one.`;
			}
			await this.#options.focus('[data-focus="replace"], [data-focus="make"]');
			return;
		}
		this.password = result.data.password;
		this.#made();
		await this.#options.focus('[aria-label="Copy password"]');
	}

	/** Sets a chosen password. Returns what came of it; a refusal of the value is the form's. */
	async set(password: string): Promise<Result<void> | undefined> {
		const api = this.#options.api();
		if (!api.setPassword) return undefined;
		const generation = this.#generation;
		const replacing = Boolean(this.details?.password_created_at);
		this.pending = true;
		this.message = '';
		const result = await api.setPassword(password);
		if (generation !== this.#generation) return undefined;
		this.pending = false;
		this.confirming = undefined;
		if (result.ok) {
			this.password = '';
			this.#made();
		} else if (!result.fields.password) {
			this.#failed(result);
			if (unknown(result)) {
				this.message = `The panel did not confirm it. Your password may have been ${
					replacing ? 'replaced' : 'set'
				}, so set it again.`;
			}
		}
		return result;
	}

	async remove(): Promise<void> {
		const generation = this.#generation;
		this.pending = true;
		this.message = '';
		const result = await this.#options.api().deletePassword();
		if (generation !== this.#generation) return;
		this.pending = false;
		this.confirming = undefined;
		if (!result.ok) {
			this.#failed(result);
			await this.#options.focus('[data-focus="delete"]');
			return;
		}
		this.password = '';
		if (this.details) this.details = { ...this.details, password_created_at: null };
		await this.#options.focus('[data-focus="make"]');
	}
}
