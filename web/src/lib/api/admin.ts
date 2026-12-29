// Email settings, mounts and the template catalogue, for admins only. Anyone else gets
// `not_found`.
import type { components } from './schema.js';
import { request } from './panel.js';

type Schemas = components['schemas'];
export type EmailSettings = Schemas['EmailSettings'];
export type UpdateEmail = Schemas['UpdateEmail'];
export type Mount = Schemas['Mount'];
export type CreateMount = Schemas['CreateMount'];
export type CatalogueEntry = Schemas['CatalogueEntry'];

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
