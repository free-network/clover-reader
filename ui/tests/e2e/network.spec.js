// Clover Reader against the live network, read-only (scripts/e2e-network.sh):
// opens a real feed from a Freenet website, without signing in.
import { test, expect } from '@playwright/test';

const APP_URL = process.env.NETWORK_APP_URL;
// The Freenet blog: a Hugo site whose feed links carry its publisher's gateway URL.
const FEED = 'freenet:CaK7kGohya2cLhoXQTLgBsrjDVLZKszD6ktexjRSaXCf/index.xml';

test.skip(!APP_URL, 'needs NETWORK_APP_URL: run through scripts/e2e-network.sh');

test('reads the Freenet blog feed from the network', async ({ page }) => {
  await page.goto(`${APP_URL}#s=${encodeURIComponent(FEED)}`);
  const app = page.frameLocator('iframe').first();
  const rows = app.locator('.item-row');
  await expect(rows.first()).toBeVisible({ timeout: 180_000 });
  expect(await rows.count()).toBeGreaterThanOrEqual(5);
  // every item has its own date from the feed
  for (const meta of await app.locator('.item-meta').allInnerTexts()) {
    expect(meta).not.toContain('seen');
  }
  await app.locator('.item-link').first().click();
  const reader = app.locator('.reader');
  await expect(reader).toContainText('Freenet');
  // the gateway URL baked into the feed became a link through this node
  await expect(reader.locator('a.original')).toHaveAttribute('href', /\/v1\/contract\/web\/CaK7kGohya2cLhoXQTLgBsrjDVLZKszD6ktexjRSaXCf\/posts\//);
  await expect(reader.locator('a.original')).toContainText('Open the original');
});

test('finds sources with the embedded clover-search', async ({ page }) => {
  await page.goto(`${APP_URL}#add`);
  const app = page.frameLocator('iframe').first();
  const search = app.locator('clover-search');
  // the search adds the followable types (DESIGN.md §3) as `type:` filters
  const result = search.evaluate((el) => new Promise((resolve) => {
    el.addEventListener('clover-search-results', (e) => resolve(e.detail), { once: true });
  }));
  await search.locator('input').fill('freenet');
  await search.locator('button').click();
  const { query, hits } = await result;
  expect(query).toBe('freenet type:feed type:website type:freebird type:river type:radica type:asocial');
  expect(hits.length).toBeGreaterThan(0);
  const source = `freenet:${hits[0].contract}`;
  // (the node may hold a sign-in: this runs against your own node)
  const signedIn = await app.getByPlaceholder('Title (optional)').isVisible();
  await search.locator('a.title').first().click();
  if (signedIn) {
    // the pick fills the add form with the source (its contract)
    await expect(app.locator('form.add-source input').first()).toHaveValue(source);
  } else {
    // the pick opens the source in the reader
    await expect.poll(() => app.locator('body').evaluate(() => decodeURIComponent(location.hash)))
      .toBe(`#s=${source}`);
    await expect(app.locator('.source-head')).toBeVisible();
  }
});
