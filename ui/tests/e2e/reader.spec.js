// clover-reader end to end, against a real (local) Freenet node (scripts/e2e.sh).
// The test plays Viso: it signs the app's challenge with a test persona.
import crypto from 'node:crypto';
import { test, expect } from '@playwright/test';

const APP_URL = process.env.APP_URL;
const SITE = process.env.SITE;

/** Viso's answer for `challenge`: the persona's signature over
 * "whoiam-connect-v1" ‖ pk ‖ len ‖ base ‖ len ‖ challenge ‖ ts. */
function visoCallback(base, challenge) {
  const seed = Buffer.alloc(32, 9);
  const sk = crypto.createPrivateKey({
    key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed]),
    format: 'der',
    type: 'pkcs8',
  });
  const pk = crypto.createPublicKey(sk).export({ format: 'der', type: 'spki' }).subarray(-32);
  const ts = Date.now();
  const u32 = (n) => { const b = Buffer.alloc(4); b.writeUInt32LE(n); return b; };
  const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b; };
  const msg = Buffer.concat([
    Buffer.from('whoiam-connect-v1'), pk,
    u32(Buffer.byteLength(base)), Buffer.from(base),
    u32(Buffer.byteLength(challenge)), Buffer.from(challenge),
    u64(ts),
  ]);
  const sig = crypto.sign(null, msg, sk);
  const url = `${base}?viso=ok&pk=${pk.toString('hex')}&sig=${sig.toString('hex')}&challenge=${encodeURIComponent(challenge)}&ts=${ts}`;
  return { url, persona: pk.toString('hex') };
}

test.describe.serial('clover-reader on a local node', () => {
  test.skip(!process.env.SITE, 'run through scripts/e2e.sh');
  /** @type {import('@playwright/test').Page} */
  let page;
  let persona;
  const problems = [];
  // the app runs in the node shell's sandboxed iframe
  const app = () => page.frameLocator('iframe').first();
  const nav = (label) => app().locator('.nav', { hasText: label });
  const go = (hash) => app().locator('body').evaluate((_, h) => { location.hash = h; }, hash);

  test.beforeAll(async ({ browser }) => {
    expect(APP_URL, 'run through scripts/e2e.sh').toBeTruthy();
    page = await browser.newPage();
    page.on('console', (m) => { if (['error', 'warning'].includes(m.type())) problems.push(m.text()); });
  });

  test('signs in through Viso', async () => {
    await page.goto(APP_URL);
    await app().getByRole('button', { name: 'Sign in with Viso' }).click();
    // the app keeps its challenge in the delegate, then has the shell open Viso
    await page.waitForURL(/connect=v1/);
    const viso = new URL(page.url());
    const back = visoCallback(viso.searchParams.get('return'), viso.searchParams.get('challenge'));
    persona = back.persona;
    await page.goto(back.url);
    await expect(app().locator('.me')).toBeVisible();
  });

  test('first device makes the vault key and the home collection', async () => {
    await go('devices');
    await expect(app().getByText('This device holds your vault key.')).toBeVisible();
    await expect(app().getByText('(this device)')).toBeVisible();
    await expect(nav('Home')).toBeVisible();
  });

  test('a website source: feed found, dates from the feed and the linked page', async () => {
    await go('add');
    await app().locator('.add-source input').first().fill(`freenet:${SITE}`);
    await app().locator('.add-source').getByRole('button', { name: 'Add' }).click();
    await go('all');
    const first = app().locator('.item-row', { hasText: 'First post' });
    const undated = app().locator('.item-row', { hasText: 'An undated post' });
    await expect(first).toBeVisible();
    await expect(undated).toBeVisible();
    // published in the feed: its own date, not "seen"
    await expect(first.locator('.item-meta')).not.toContainText('seen');
    // no date in the feed: the linked page's article:published_time
    await expect(undated.locator('.item-meta')).toContainText('(page date)');
  });

  test('reads and stars an item', async () => {
    await app().locator('.item-link', { hasText: 'First post' }).click();
    await expect(app().locator('.reader')).toContainText('Hello from');
    await expect(app().locator('.item-row.read', { hasText: 'First post' })).toBeVisible();
    await app().locator('.item-row', { hasText: 'First post' }).locator('.star').click();
    await go('starred');
    await expect(app().locator('.item-row', { hasText: 'First post' })).toBeVisible();
  });

  test('a private collection is made public, one way', async () => {
    await go('all');
    await app().locator('.new-collection input').fill('Tech news');
    await app().locator('.new-collection').getByRole('button', { name: 'Create' }).click();
    await expect(nav('🔒 Tech news')).toBeVisible();
    const form = app().locator('.collection .add-source');
    await form.locator('input').first().fill(`freenet:${SITE}/feed.xml`);
    await form.getByRole('button', { name: 'Add' }).click();
    await expect(app().locator('.source-list')).toContainText('feed.xml');

    await app().getByRole('button', { name: 'Make public…' }).click();
    await expect(app().getByText("This can't be undone.")).toBeVisible();
    await app().getByRole('button', { name: 'Make public for good' }).click();
    await expect(nav('🌐 Tech news')).toBeVisible();
    await expect(app().getByRole('button', { name: 'Make public…' })).toHaveCount(0);

    await go(`p=${persona}`);
    await expect(app().locator('.follow-list')).toContainText('Tech news');
  });

  test('after a reload: sign-in, vault key, collections and stars persist', async () => {
    await page.waitForTimeout(4000); // let the node take the last writes
    await page.goto(APP_URL);
    await expect(app().locator('.me')).toBeVisible();
    await expect(nav('🌐 Tech news')).toBeVisible();
    await go('starred');
    await expect(app().locator('.item-row', { hasText: 'First post' })).toBeVisible();
    await go('devices');
    await expect(app().getByText('This device holds your vault key.')).toBeVisible();
  });

  test.afterEach(async ({}, info) => {
    if (info.status !== info.expectedStatus) {
      const shown = await app().locator('body').innerText().catch(() => '(unreadable)');
      console.log(`--- the app showed:\n${shown.slice(0, 3000)}\n--- console:\n${problems.slice(-20).join('\n')}`);
    }
  });

  test.afterAll(() => {
    // ignore the node's own noise; fail on panics from our wasm
    expect(problems.filter((p) => p.includes('panicked'))).toEqual([]);
  });
});
