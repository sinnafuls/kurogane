// Private networks, as `docs/api/private-networks.md` describes them.
import type { components } from './schema.js';
import { request } from './panel.js';

type Schemas = components['schemas'];
export type PrivateNetwork = Schemas['PrivateNetwork'];
export type PrivateNetworkServer = Schemas['PrivateNetworkServer'];
export type CreatePrivateNetwork = Schemas['CreatePrivateNetwork'];

const id = encodeURIComponent;
const one = (networkId: string) => `/private-networks/${id(networkId)}`;
const member = (networkId: string, serverId: string) => `${one(networkId)}/servers/${id(serverId)}`;

export const privateNetworksApi = {
	list: (signal?: AbortSignal) => request<PrivateNetwork[]>('GET', '/private-networks', { signal }),
	create: (body: CreatePrivateNetwork) =>
		request<PrivateNetwork>('POST', '/private-networks', { body }),
	rename: (networkId: string, name: string) =>
		request<PrivateNetwork>('PATCH', one(networkId), { body: { name } }),
	remove: (networkId: string) => request<void>('DELETE', one(networkId)),
	/** Puts a server into the network, or gives it another alias there. */
	join: (networkId: string, serverId: string, alias: string) =>
		request<PrivateNetwork>('PUT', member(networkId, serverId), { body: { alias } }),
	leave: (networkId: string, serverId: string) =>
		request<void>('DELETE', member(networkId, serverId))
};

export type PrivateNetworksApi = typeof privateNetworksApi;
