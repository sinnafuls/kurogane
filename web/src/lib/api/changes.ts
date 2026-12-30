// A server's software and the changes made to it, as docs/api/changes.md describes them.
import { request } from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type Change = Schemas['Change'];
export type ChangeStatus = Schemas['ChangeStatus'];
export type ChangeSoftware = Schemas['ChangeSoftware'];
export type Software = Schemas['Software'];
export type SoftwareKind = Schemas['SoftwareKind'];
export type SoftwareVersions = Schemas['SoftwareVersions'];

/** The panel asks the makers of the software before it answers these. */
const SLOW = 60_000;

const id = encodeURIComponent;
const server = (serverId: string) => `/servers/${id(serverId)}`;

export const getSoftware = (serverId: string, signal?: AbortSignal) =>
	request<Software>('GET', `${server(serverId)}/software`, { signal });

/** Without a version, the loaders are those for the newest one. */
export const softwareVersions = (
	serverId: string,
	kind: SoftwareKind,
	version?: string,
	signal?: AbortSignal
) =>
	request<SoftwareVersions>('GET', `${server(serverId)}/software/${kind}/versions`, {
		query: { version },
		signal,
		timeoutMs: SLOW
	});

export const changeSoftware = (serverId: string, body: ChangeSoftware) =>
	request<Change>('POST', `${server(serverId)}/software`, { body, timeoutMs: SLOW });

/** The latest 10, newest first. */
export const listChanges = (serverId: string, signal?: AbortSignal) =>
	request<Change[]>('GET', `${server(serverId)}/changes`, { signal });

export const rollBackChange = (serverId: string, changeId: string) =>
	request<Change>('POST', `${server(serverId)}/changes/${id(changeId)}/rollback`);

export const cancelChange = (serverId: string, changeId: string) =>
	request<void>('POST', `${server(serverId)}/changes/${id(changeId)}/cancel`);
