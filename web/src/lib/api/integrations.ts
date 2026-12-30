// The mod sources, for admins, as docs/api/content.md describes them. A key is never sent
// back, only its last four characters.
import { request } from './panel.js';
import type { components } from './schema';

type Schemas = components['schemas'];

export type Integrations = Schemas['Integrations'];
export type IntegrationSource = Schemas['IntegrationSource'];
export type Source = Schemas['Source'];

/** Trying a source out makes the panel ask it before it answers. */
const SLOW = 60_000;

const one = (source: Source) => `/admin/integrations/${source}`;

export const integrationsApi = {
	get: (signal?: AbortSignal) => request<Integrations>('GET', '/admin/integrations', { signal }),
	update: (body: Schemas['UpdateIntegrations']) =>
		request<Integrations>('PATCH', '/admin/integrations', { body }),
	updateSource: (source: Source, body: Schemas['UpdateIntegration']) =>
		request<IntegrationSource>('PATCH', one(source), { body, timeoutMs: SLOW }),
	test: (source: Source) =>
		request<IntegrationSource>('POST', `${one(source)}/test`, { timeoutMs: SLOW })
};
