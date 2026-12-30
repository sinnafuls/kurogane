// Cloudflare tokens, shared domains and a server's addresses, as docs/api/domains.md describes them.
import { request } from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type DnsCredential = Schemas['DnsCredential'];
export type DnsZone = Schemas['DnsZone'];
export type SharedDomain = Schemas['SharedDomain'];
export type ServerDomain = Schemas['ServerDomain'];
export type ServerDomains = Schemas['ServerDomains'];
export type CreateServerDomain = Schemas['CreateServerDomain'];
export type DomainKind = Schemas['DomainKind'];

const id = encodeURIComponent;
/** The panel asks Cloudflare before it answers these. */
const SLOW = 60_000;

/** The panel's own tokens, for admins, or the signed-in person's. A token is never sent back. */
export function dnsCredentialsApi(scope: 'admin' | 'account') {
	const base = `/${scope}/dns-credentials`;
	const one = (credentialId: string) => `${base}/${id(credentialId)}`;
	return {
		list: (signal?: AbortSignal) => request<DnsCredential[]>('GET', base, { signal }),
		create: (body: Schemas['CreateDnsCredential']) =>
			request<DnsCredential>('POST', base, { body, timeoutMs: SLOW }),
		update: (credentialId: string, body: Schemas['UpdateDnsCredential']) =>
			request<DnsCredential>('PATCH', one(credentialId), { body, timeoutMs: SLOW }),
		remove: (credentialId: string) => request<void>('DELETE', one(credentialId)),
		test: (credentialId: string) =>
			request<DnsCredential>('POST', `${one(credentialId)}/test`, { timeoutMs: SLOW }),
		zones: (credentialId: string) =>
			request<DnsZone[]>('GET', `${one(credentialId)}/zones`, { timeoutMs: SLOW })
	};
}

export type DnsCredentialsApi = ReturnType<typeof dnsCredentialsApi>;

/** For admins. */
export const sharedDomainsApi = {
	list: (signal?: AbortSignal) => request<SharedDomain[]>('GET', '/admin/domains', { signal }),
	create: (body: Schemas['CreateSharedDomain']) =>
		request<SharedDomain>('POST', '/admin/domains', { body, timeoutMs: SLOW }),
	update: (domainId: string, body: Schemas['UpdateSharedDomain']) =>
		request<SharedDomain>('PATCH', `/admin/domains/${id(domainId)}`, { body }),
	remove: (domainId: string) => request<void>('DELETE', `/admin/domains/${id(domainId)}`)
};

export type SharedDomainsApi = typeof sharedDomainsApi;

export function serverDomainsApi(serverId: string) {
	const base = `/servers/${id(serverId)}/domains`;
	return {
		list: (signal?: AbortSignal) => request<ServerDomains>('GET', base, { signal }),
		create: (body: CreateServerDomain) =>
			request<ServerDomain>('POST', base, { body, timeoutMs: SLOW }),
		remove: (domainId: string) => request<void>('DELETE', `${base}/${id(domainId)}`),
		/** The domains of one of the caller's own tokens. */
		zones: (credentialId: string) => dnsCredentialsApi('account').zones(credentialId)
	};
}

export type ServerDomainsApi = ReturnType<typeof serverDomainsApi>;
