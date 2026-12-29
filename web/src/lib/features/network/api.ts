// The port endpoints of one server, as docs/api/network.md describes them.
import { request, type Port, type PortList } from '#lib/api/panel.js';

const id = encodeURIComponent;

export function networkApi(serverId: string) {
	const base = `/servers/${id(serverId)}`;
	const one = (portId: string) => `${base}/ports/${id(portId)}`;
	return {
		/** The primary port first. */
		list: (signal?: AbortSignal) => request<PortList>('GET', `${base}/ports`, { signal }),
		/** `port` is for admins. Without it the panel takes the lowest free one. */
		add: (body: { note: string; port?: number }) =>
			request<Port>('POST', `${base}/ports`, { body }),
		update: (portId: string, body: { note?: string; primary?: true }) =>
			request<Port>('PATCH', one(portId), { body }),
		remove: (portId: string) => request<void>('DELETE', one(portId)),
		/** For admins. */
		setLimit: (limit: number) =>
			request<{ limit: number }>('PATCH', `${base}/network-settings`, { body: { limit } })
	};
}

export type NetworkApi = ReturnType<typeof networkApi>;
