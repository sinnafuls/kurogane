// The players, worlds, config, crash, log and icon calls of docs/api/game-tools.md.
import { api } from './client.js';
import { failure, refusal, send, type Result } from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type Players = Schemas['Players'];
export type Player = Schemas['Player'];
export type PlayerDetails = Schemas['PlayerDetails'];
export type PlayerItem = Schemas['PlayerItem'];
export type ListedPlayer = Schemas['ListedPlayer'];
export type PlayerAction = Schemas['PlayerAction'];
export type Action = Schemas['Action'];
export type World = Schemas['World'];
export type ConfigFile = Schemas['ConfigFile'];
export type ConfigForm = Schemas['ConfigForm'];
/**
 * One changed setting. Written out here: the generated schema gives this name to the change of
 * a server's software.
 */
export interface ConfigChange {
	key: string[];
	value: unknown;
}
export type ConfigEntry = Schemas['ConfigEntry'];
export type Crash = Schemas['Crash'];
export type CrashReport = Schemas['CrashReport'];
export type LogFile = Schemas['LogFile'];
export type SharedLog = Schemas['SharedLog'];

/** A config form and the version it was read at. */
export interface OpenConfig {
	form: ConfigForm;
	etag: string;
}

/** The node is asked for many files before some of these answer. */
const SLOW = 60_000;

export function gameApi(serverId: string) {
	const params = { path: { id: serverId } };
	const iconUrl = `/api/v1/servers/${encodeURIComponent(serverId)}/icon`;

	async function config(
		call: (signal: AbortSignal) => Promise<{ data?: unknown; error?: unknown; response: Response }>,
		cancelled?: AbortSignal
	): Promise<Result<OpenConfig>> {
		let etag = '';
		const result = await send<ConfigForm>(async (signal) => {
			const answer = await call(signal);
			etag = answer.response.headers.get('etag') ?? '';
			return answer as { data?: ConfigForm; error?: unknown; response: Response };
		}, cancelled);
		return result.ok ? { ok: true, data: { form: result.data, etag } } : result;
	}

	async function icon(method: 'PUT' | 'DELETE', body?: Blob): Promise<Result<void>> {
		try {
			const response = await fetch(iconUrl, {
				method,
				credentials: 'same-origin',
				headers: body && { 'content-type': 'image/png' },
				body,
				signal: AbortSignal.timeout(SLOW)
			});
			if (response.ok) return { ok: true, data: undefined };
			return refusal(response.status, await response.json().catch(() => undefined));
		} catch {
			return failure(0, 'unreachable');
		}
	}

	return {
		players: (cancelled?: AbortSignal) =>
			send<Players>(
				(signal) => api.GET('/api/v1/servers/{id}/players', { params, signal }),
				cancelled
			),
		player: (uuid: string, cancelled?: AbortSignal) =>
			send<PlayerDetails>(
				(signal) =>
					api.GET('/api/v1/servers/{id}/players/{uuid}', {
						params: { path: { id: serverId, uuid } },
						signal
					}),
				cancelled
			),
		act: (body: PlayerAction) =>
			send<void>((signal) =>
				api.POST('/api/v1/servers/{id}/players/actions', { params, body, signal })
			),
		setWhitelist: (enabled: boolean) =>
			send<void>((signal) =>
				api.PATCH('/api/v1/servers/{id}/players/whitelist', { params, body: { enabled }, signal })
			),

		worlds: (cancelled?: AbortSignal) =>
			send<World[]>(
				(signal) => api.GET('/api/v1/servers/{id}/worlds', { params, signal }),
				cancelled
			),
		useWorld: (name: string) =>
			send<void>((signal) =>
				api.POST('/api/v1/servers/{id}/worlds/use', { params, body: { name }, signal })
			),
		resetWorld: (body: Schemas['ResetWorld']) =>
			send<void>((signal) =>
				api.POST('/api/v1/servers/{id}/worlds/reset', { params, body, signal })
			),
		importWorld: (path: string, name: string) =>
			send<Schemas['JobStarted']>((signal) =>
				api.POST('/api/v1/servers/{id}/worlds/import', { params, body: { path, name }, signal })
			),

		configFiles: (cancelled?: AbortSignal) =>
			send<ConfigFile[]>(
				(signal) => api.GET('/api/v1/servers/{id}/config', { params, signal }),
				cancelled
			),
		openConfig: (path: string, cancelled?: AbortSignal) =>
			config(
				(signal) =>
					api.GET('/api/v1/servers/{id}/config/file', {
						params: { ...params, query: { path } },
						signal
					}),
				cancelled
			),
		saveConfig: (path: string, etag: string, changes: ConfigChange[]) =>
			config((signal) =>
				api.PATCH('/api/v1/servers/{id}/config/file', {
					params: { ...params, query: { path }, header: { 'If-Match': etag } },
					body: { changes } as unknown as Schemas['ConfigChanges'],
					signal
				})
			),

		crashes: (cancelled?: AbortSignal) =>
			send<Crash[]>(
				(signal) => api.GET('/api/v1/servers/{id}/crashes', { params, signal }),
				cancelled
			),
		crash: (path: string, cancelled?: AbortSignal) =>
			send<CrashReport>(
				(signal) =>
					api.GET('/api/v1/servers/{id}/crashes/report', {
						params: { ...params, query: { path } },
						signal
					}),
				cancelled
			),
		logs: (cancelled?: AbortSignal) =>
			send<LogFile[]>(
				(signal) => api.GET('/api/v1/servers/{id}/logs', { params, signal }),
				cancelled
			),
		share: (path: string) =>
			send<SharedLog>(
				(signal) => api.POST('/api/v1/servers/{id}/logs/share', { params, body: { path }, signal }),
				AbortSignal.timeout(SLOW)
			),

		iconUrl,
		uploadIcon: (png: Blob) => icon('PUT', png),
		removeIcon: () => icon('DELETE')
	};
}

export type GameApi = ReturnType<typeof gameApi>;
