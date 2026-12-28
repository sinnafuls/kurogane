import { defineConfig, devices } from '@playwright/test';
import { panelUrl } from './e2e/support/env';

const desktop = { viewport: { width: 1440, height: 900 } };
const phone = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };

// `vite dev` serves these pages from one thread, module by module, so they are tested once the
// other tests no longer take the machine's time.
const development = '**/development-pages.spec.ts';
const others = ['desktop', 'phone'];

// Needs DATABASE_URL (a PostgreSQL server where databases may be created), psql on the
// PATH, a finished `pnpm build` and the debug binary. The global setup starts the rest.
export default defineConfig({
	testDir: 'e2e',
	globalSetup: './e2e/support/global-setup.ts',
	fullyParallel: true,
	forbidOnly: !!process.env.CI,
	reporter: process.env.CI ? [['list'], ['html', { open: 'never' }]] : 'list',
	use: { ...devices['Desktop Chrome'], baseURL: panelUrl, trace: 'retain-on-failure' },
	projects: [
		{ name: 'desktop', testIgnore: development, use: desktop },
		{ name: 'phone', testIgnore: development, use: phone },
		{ name: 'desktop-dev', testMatch: development, dependencies: others, use: desktop },
		{ name: 'phone-dev', testMatch: development, dependencies: others, use: phone }
	]
});
