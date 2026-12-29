// What the Settings page asks of the panel for one server, as docs/api/network.md and
// docs/api/servers.md describe it.
import { usersApi } from '#lib/api/accounts.js';
import {
	reinstallServer,
	request,
	type Job,
	type Mount,
	type Server,
	type UpdateServer
} from '#lib/api/panel.js';

const id = encodeURIComponent;

export function settingsApi(serverId: string) {
	const base = `/servers/${id(serverId)}`;
	const admin = `/admin/servers/${id(serverId)}`;
	return {
		rename: (name: string) => request<Server>('PATCH', base, { body: { name } }),
		reinstall: (name: string) => reinstallServer(serverId, name),
		/** `name` must be the server's name, typed by the person who asks. */
		remove: (name: string) => request<{ job: Job }>('DELETE', base, { body: { name } }),
		// The rest is for admins.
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
