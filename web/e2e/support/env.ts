export const panelPort = Number(process.env.KUROGANE_E2E_PORT ?? 8084);
export const vitePort = Number(process.env.KUROGANE_E2E_VITE_PORT ?? 5184);
/** Each worker's own panel takes two ports from here, one for browsers and one for nodes. */
export const workerPortBase = Number(process.env.KUROGANE_E2E_WORKER_PORT_BASE ?? 8600);

/** The built app, served by the panel. */
export const panelUrl = `http://localhost:${panelPort}`;
/** `vite dev`, which alone serves the development-only pages. */
export const devUrl = `http://localhost:${vitePort}`;

export const adminName = 'e2e-admin';
export const password = 'correct-horse-battery-9';
export const sessionCookieName = '__Host-kurogane_session';

export const devPages = [
	'/design',
	'/preview/nodes/new',
	'/preview/servers',
	'/preview/servers/survival-smp',
	'/preview/servers/survival-smp/startup',
	'/preview/templates',
	'/preview/templates/import',
	'/preview/templates/edit',
	'/preview/account',
	'/preview/users',
	'/preview/audit-log',
	'/preview/servers/survival-smp/members',
	'/preview/servers/survival-smp/activity',
	'/preview/sign-in',
	'/preview/invite',
	'/preview/reset-password',
	'/preview/two-factor'
];
