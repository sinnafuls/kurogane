import { defineConfig, devices } from '@playwright/test';
import { panelUrl } from './e2e/support/env';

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
		{ name: 'desktop', use: { viewport: { width: 1440, height: 900 } } },
		{
			name: 'phone',
			use: { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true }
		}
	]
});
