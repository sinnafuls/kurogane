import createClient from 'openapi-fetch';
import type { components, paths } from './schema';

export type Problem = components['schemas']['Problem'];
export type SessionInfo = components['schemas']['SessionInfo'];
export type User = components['schemas']['User'];

/** The typed panel API. The session cookie is sent by the browser. */
export const api = createClient<paths>({ baseUrl: '/', credentials: 'same-origin' });
