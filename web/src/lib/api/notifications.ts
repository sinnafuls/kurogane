// Notification targets, as docs/api/notifications.md describes them.
import { request } from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type NotificationTarget = Schemas['NotificationTarget'];
export type Channel = Schemas['Channel'];
export type NotificationEvent = Schemas['Event'];

const id = encodeURIComponent;

/** The panel's targets, for admins, or the signed-in person's own. */
export function notificationsApi(scope: 'admin' | 'account') {
	const base = `/${scope}/notifications`;
	const one = (targetId: string) => `${base}/${id(targetId)}`;
	return {
		list: (signal?: AbortSignal) => request<NotificationTarget[]>('GET', base, { signal }),
		create: (body: Schemas['CreateNotificationTarget']) =>
			request<NotificationTarget>('POST', base, { body }),
		update: (targetId: string, body: Schemas['UpdateNotificationTarget']) =>
			request<NotificationTarget>('PATCH', one(targetId), { body }),
		remove: (targetId: string) => request<void>('DELETE', one(targetId)),
		/** The panel sends the message before it answers. */
		test: (targetId: string) =>
			request<Schemas['NotificationTest']>('POST', `${one(targetId)}/test`, { timeoutMs: 30_000 })
	};
}

export type NotificationsApi = ReturnType<typeof notificationsApi>;
