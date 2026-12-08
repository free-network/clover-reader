// Run through scripts/e2e.sh, which starts a throwaway node, deploys the app
// and the test site, and sets APP_URL, SITE and CHROME.
import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: '.',
  timeout: 10 * 60 * 1000,
  expect: { timeout: 90 * 1000 },
  workers: 1,
  reporter: 'list',
  use: {
    headless: true,
    launchOptions: { executablePath: process.env.CHROME, args: ['--no-sandbox', '--disable-gpu'] },
    trace: 'retain-on-failure',
  },
});
