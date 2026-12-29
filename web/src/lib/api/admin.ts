// Email settings, mounts, the template catalogue and migrations from Pterodactyl, for admins
// only. Anyone else gets `not_found`.
import type { components } from './schema.js';
import { request } from './panel.js';

type Schemas = components['schemas'];
export type EmailSettings = Schemas['EmailSettings'];
export type UpdateEmail = Schemas['UpdateEmail'];
export type Mount = Schemas['Mount'];
export type CreateMount = Schemas['CreateMount'];
export type CatalogueEntry = Schemas['CatalogueEntry'];
export type Migration = Schemas['Migration'];
export type CopyServers = Schemas['CopyServers'];
export type Copying = Schemas['Copying'];
export type PersonLink = Schemas['PersonLink'];
export type SourceServer = Schemas['SourceServer'];

const id = encodeURIComponent;

export const emailApi = {
	get: (signal?: AbortSignal) => request<EmailSettings>('GET', '/admin/email', { signal }),
	set: (body: UpdateEmail) => request<EmailSettings>('PUT', '/admin/email', { body }),
	/** Stops sending email and forgets the settings. */
	remove: () => request<void>('DELETE', '/admin/email'),
	/** Sends a letter to the admin's own address. The panel gives the mail server 30 seconds. */
	test: () => request<Schemas['EmailTest']>('POST', '/admin/email/test', { timeoutMs: 40_000 })
};

export type EmailApi = typeof emailApi;

export const mountsApi = {
	list: (signal?: AbortSignal) => request<Mount[]>('GET', '/admin/mounts', { signal }),
	create: (body: CreateMount) => request<Mount>('POST', '/admin/mounts', { body }),
	update: (mountId: string, body: Partial<CreateMount>) =>
		request<Mount>('PATCH', `/admin/mounts/${id(mountId)}`, { body }),
	remove: (mountId: string) => request<void>('DELETE', `/admin/mounts/${id(mountId)}`)
};

export type MountsApi = typeof mountsApi;

export const catalogueApi = {
	list: (signal?: AbortSignal) => request<CatalogueEntry[]>('GET', '/admin/catalogue', { signal }),
	/** `acceptRoot` is needed where the entry's install script runs as root. */
	add: (entryId: string, acceptRoot: boolean) =>
		request<Schemas['TemplateDetails']>('POST', `/admin/catalogue/${id(entryId)}`, {
			body: { accept_root: acceptRoot }
		})
};

export type CatalogueApi = typeof catalogueApi;

// The panel reads the other one before it answers, which takes far longer than other calls.
export const migrationsApi = {
	list: (signal?: AbortSignal) => request<Migration[]>('GET', '/admin/migrations', { signal }),
	connect: (body: Schemas['CreateMigration']) =>
		request<Migration>('POST', '/admin/migrations', { body, timeoutMs: 120_000 }),
	/** Forgets the key, the password and the list. */
	remove: (migrationId: string) => request<void>('DELETE', `/admin/migrations/${id(migrationId)}`),
	hostKey: (migrationId: string, body: Schemas['AskHostKey']) =>
		request<Schemas['SourceHostKey']>('POST', `/admin/migrations/${id(migrationId)}/host-key`, {
			body,
			timeoutMs: 30_000
		}),
	/** The links of the answer are shown this once, so it is waited for. */
	copy: (migrationId: string, body: CopyServers) =>
		request<Copying>('POST', `/admin/migrations/${id(migrationId)}/servers`, {
			body,
			timeoutMs: 600_000
		}),
	cancel: (migrationId: string, itemId: string) =>
		request<void>('POST', `/admin/migrations/${id(migrationId)}/servers/${id(itemId)}/cancel`)
};

export type MigrationsApi = typeof migrationsApi;
