import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
	testDir: 'e2e',
	globalSetup: './e2e/server.ts',
	forbidOnly: !!process.env.CI,
	reporter: 'list',
	use: {
		...devices['Desktop Firefox'],
		baseURL: 'http://127.0.0.1:38110',
		trace: 'retain-on-failure'
	}
});
