// The calls of docs/api/branding.md.
import { failure, refusal, request, type Result } from '#lib/api/panel.js';
import type { Branding } from '#lib/branding.svelte.js';

export interface UpdateBranding {
	name?: string | null;
	accent_dark?: string | null;
	accent_light?: string | null;
	default_theme?: Branding['default_theme'];
}

export type Picture = 'logo' | 'icon';

async function picture(part: Picture, body?: Blob): Promise<Result<Branding>> {
	try {
		const response = await fetch(`/api/v1/admin/branding/${part}`, {
			method: body ? 'PUT' : 'DELETE',
			credentials: 'same-origin',
			headers: body && { 'content-type': 'image/png' },
			body,
			signal: AbortSignal.timeout(60_000)
		});
		const answer: unknown = await response.json().catch(() => undefined);
		if (!response.ok) return refusal(response.status, answer);
		return answer ? { ok: true, data: answer as Branding } : failure(200, 'unavailable');
	} catch {
		return failure(0, 'unreachable');
	}
}

export const brandingApi = {
	get: (signal?: AbortSignal) => request<Branding>('GET', '/branding', { signal }),
	update: (body: UpdateBranding) => request<Branding>('PATCH', '/admin/branding', { body }),
	setPicture: (part: Picture, file: Blob) => picture(part, file),
	removePicture: (part: Picture) => picture(part)
};
