// The calls of docs/api/branding.md.
import { picture, request } from '#lib/api/panel.js';
import type { Branding } from '#lib/branding.svelte.js';

export interface UpdateBranding {
	name?: string | null;
	accent_dark?: string | null;
	accent_light?: string | null;
	default_theme?: Branding['default_theme'];
}

export type Picture = 'logo' | 'icon';

export const brandingApi = {
	get: (signal?: AbortSignal) => request<Branding>('GET', '/branding', { signal }),
	update: (body: UpdateBranding) => request<Branding>('PATCH', '/admin/branding', { body }),
	setPicture: (part: Picture, file: Blob) => picture<Branding>(`/admin/branding/${part}`, file),
	removePicture: (part: Picture) => picture<Branding>(`/admin/branding/${part}`)
};
