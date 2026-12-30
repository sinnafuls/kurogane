// What the Settings page asks of the panel for one server, as docs/api/network.md and
// docs/api/servers.md describe it.
import { usersApi } from '#lib/api/accounts.js';
import {
	listNodes,
	reinstallServer,
	request,
	type Job,
	type Mount,
	type Server,
	type UpdateServer
} from '#lib/api/panel.js';
import type { components } from '#lib/api/schema.js';

type Schemas = components['schemas'];

const id = encodeURIComponent;

export function settingsApi(serverId: string) {
	const base = `/servers/${id(serverId)}`;
	const admin = `/admin/servers/${id(serverId)}`;
	return {
		rename: (name: string) => request<Server>('PATCH', base, { body: { name } }),
		reinstall: (name: string) => reinstallServer(serverId, name),
		/** `name` must be the server's name, typed by the person who asks. */
		remove: (name: string) => request<{ job: Job }>('DELETE', base, { body: { name } }),
		sleep: (signal?: AbortSignal) =>
			request<Schemas['SleepSettings']>('GET', `${base}/sleep`, { signal }),
		setSleep: (after_minutes: number | null) =>
			request<Schemas['SleepSettings']>('PUT', `${base}/sleep`, { body: { after_minutes } }),
		/** The panel waits for the node to ask the other host. */
		checkImport: (host: string, port: number) =>
			request<Schemas['ImportFingerprint']>('POST', `${base}/import/check`, {
				body: { host, port },
				timeoutMs: 60_000
			}),
		importFiles: (body: Schemas['ImportFromSftp']) =>
			request<{ job: Job }>('POST', `${base}/import`, { body }),
		cancelImport: () => request<void>('POST', `${base}/import/cancel`),
		// The rest is for admins.
		clone: (body: Schemas['CloneServer']) =>
			request<Schemas['ServerCreated']>('POST', `${base}/clone`, { body }),
		nodes: (signal?: AbortSignal) => listNodes(signal),
		/** `port` is the primary one on the new node. */
		move: (nodeId: string, port?: number) =>
			request<{ job: Job }>('POST', `${base}/move`, { body: { node_id: nodeId, port } }),
		cancelMove: () => request<void>('POST', `${base}/move/cancel`),
		change: (body: UpdateServer) => request<Server>('PATCH', admin, { body }),
		suspend: (suspended: boolean) =>
			request<void>('POST', `${admin}/${suspended ? 'suspend' : 'unsuspend'}`),
		users: (signal?: AbortSignal) => usersApi.users(signal),
		mounts: (signal?: AbortSignal) => request<Mount[]>('GET', '/admin/mounts', { signal }),
		assigned: (signal?: AbortSignal) => request<Mount[]>('GET', `${admin}/mounts`, { signal }),
		assign: (ids: string[]) =>
			request<Mount[]>('PUT', `${admin}/mounts`, { body: { mount_ids: ids } })
	};
}

export type SettingsApi = ReturnType<typeof settingsApi>;
