// Resource history and alerts of one server, as docs/api/history.md describes them.
import { request } from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type History = Schemas['History'];
export type HistorySample = Schemas['HistorySample'];
export type HistoryMark = Schemas['HistoryMark'];
export type Alert = Schemas['Alert'];
export type AlertMetric = Schemas['AlertMetric'];
export type HistoryRange = 'day' | 'week' | 'quarter';

const id = encodeURIComponent;

export function historyApi(serverId: string) {
	const base = `/servers/${id(serverId)}`;
	const one = (alertId: string) => `${base}/alerts/${id(alertId)}`;
	return {
		history: (range: HistoryRange, signal?: AbortSignal) =>
			request<History>('GET', `${base}/history?range=${range}`, { signal }),
		alerts: (signal?: AbortSignal) => request<Alert[]>('GET', `${base}/alerts`, { signal }),
		add: (body: Schemas['CreateAlert']) => request<Alert>('POST', `${base}/alerts`, { body }),
		update: (alertId: string, body: Schemas['UpdateAlert']) =>
			request<Alert>('PATCH', one(alertId), { body }),
		remove: (alertId: string) => request<void>('DELETE', one(alertId))
	};
}

export type HistoryApi = ReturnType<typeof historyApi>;
