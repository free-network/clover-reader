// clover-reader end to end, against a real (local) Freenet node (scripts/e2e.sh).
// The test plays Viso: it signs the app's challenge with a test persona.
import crypto from 'node:crypto';
import { test, expect } from '@playwright/test';

const APP_URL = process.env.APP_URL;
const SITE = process.env.SITE;

/** Viso's per-app secret for the test persona (Viso derives it from the persona key). */
const APP_SECRET = Buffer.alloc(32, 11);

/** Seals `secret` to the app's one-time X25519 key (the challenge's nonce), as
 * Viso does for `key=v1`: `#esk=<viso epk>.<AES-256-GCM ciphertext ‖ tag>`. */
function sealAppSecret(challenge, secret) {
  const appEpk = Buffer.from(challenge.split('.').pop(), 'hex');
  const appPub = crypto.createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b656e032100', 'hex'), appEpk]), format: 'der', type: 'spki',
  });
  const viso = crypto.generateKeyPairSync('x25519');
  const visoEpk = viso.publicKey.export({ format: 'der', type: 'spki' }).subarray(-32);
  const shared = crypto.diffieHellman({ privateKey: viso.privateKey, publicKey: appPub });
  const key = Buffer.from(crypto.hkdfSync('sha256', shared, Buffer.concat([visoEpk, appEpk]), 'viso connect v1 app secret', 32));
  const c = crypto.createCipheriv('aes-256-gcm', key, Buffer.alloc(12));
  c.setAAD(Buffer.from(challenge));
  const ct = Buffer.concat([c.update(secret), c.final(), c.getAuthTag()]);
  return `${visoEpk.toString('hex')}.${ct.toString('hex')}`;
}

/** The Ed25519 key with seed `seed`: `{ sk, pk }` (pk raw 32 bytes). */
function ed25519(seed) {
  const sk = crypto.createPrivateKey({
    key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed]),
    format: 'der',
    type: 'pkcs8',
  });
  return { sk, pk: crypto.createPublicKey(sk).export({ format: 'der', type: 'spki' }).subarray(-32) };
}

/** Viso's answer to a `key=v1` sign-in, as the real Viso builds it: the app
 * secret is the app key, so the signed challenge is `wd1.<its key>.<our nonce>`;
 * the persona signs "whoiam-connect-v1" ‖ pk ‖ len ‖ base ‖ len ‖ challenge ‖ ts,
 * and the secret comes sealed in the fragment. */
function visoCallback(base, requested) {
  const { sk, pk } = ed25519(Buffer.alloc(32, 9));
  const challenge = `wd1.${ed25519(APP_SECRET).pk.toString('hex')}.${requested.split('.').pop()}`;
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
  const url = `${base}?viso=ok&pk=${pk.toString('hex')}&sig=${sig.toString('hex')}&challenge=${encodeURIComponent(challenge)}&ts=${ts}#esk=${sealAppSecret(challenge, APP_SECRET)}`;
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
    page.on('pageerror', (e) => problems.push(`page error: ${e.message}\n${e.stack ?? ''}`.slice(0, 1500)));
  });

  /** Sign in with Viso: the app keeps its challenge in the delegate, has the
   * shell open Viso (asking for the app secret), and we answer as Viso. */
  async function signIn() {
    await app().getByRole('button', { name: 'Sign in with Viso' }).click();
    await page.waitForURL(/connect=v1/);
    const viso = new URL(page.url());
    expect(viso.searchParams.get('key')).toBe('v1');
    expect(viso.searchParams.get('challenge').endsWith(`.${viso.searchParams.get('epk')}`)).toBe(true);
    const back = visoCallback(viso.searchParams.get('return'), viso.searchParams.get('challenge'));
    persona = back.persona;
    await page.goto(back.url);
    await expect(app().locator('.me')).toBeVisible();
  }

  test('signs in through Viso', async () => {
    await page.goto(APP_URL);
    await signIn();
  });

  test('the shell shows our name and icon in the tab', async () => {
    await expect(page).toHaveTitle('Clover Reader');
    await expect(page.locator('link[rel="icon"]')).toHaveAttribute('href', /^data:image\/svg\+xml,.*f97316/);
  });

  test('first sign-in creates the private home collection', async () => {
    await go('account');
    await expect(app().getByText('Any node you sign in on with this persona can read them')).toBeVisible();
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

  test('a source can be renamed, and back to its feed title', async () => {
    await nav('Home').click();
    const row = app().locator('.source-list li', { hasText: SITE });
    await row.getByRole('button', { name: 'Rename' }).click();
    await row.getByLabel('Source name').fill('My test blog');
    await row.getByRole('button', { name: 'Save' }).click();
    await expect(row.locator('a')).toHaveText('My test blog');
    // the timeline names the source by it too
    await go('all');
    await expect(app().locator('.item-row', { hasText: 'First post' })).toContainText('My test blog');
    await nav('Home').click();
    await row.getByRole('button', { name: 'Rename' }).click();
    await row.getByLabel('Source name').fill('');
    await row.getByRole('button', { name: 'Save' }).click();
    await expect(row.locator('a')).not.toHaveText('My test blog');
  });

  test('a private collection is made public, one way', async () => {
    await go('all');
    await app().locator('.new-collection input[type=text]').fill('Tech news');
    await app().locator('.new-collection').getByRole('button', { name: 'Create' }).click();
    await expect(nav('🔒 Tech news')).toBeVisible();
    const form = app().locator('.collection .add-source').first();
    // pasted from a browser: a node gateway URL becomes a freenet: source
    await form.locator('input').first().fill(`${new URL(APP_URL).origin}/v1/contract/web/${SITE}/feed.xml`);
    await expect(form).toContainText(`Will be added as freenet:${SITE}/feed.xml`);
    await form.getByRole('button', { name: 'Add' }).click();
    await expect(app().locator('.source-list')).toContainText(`freenet:${SITE}/feed.xml`);

    await app().getByRole('button', { name: 'Make public…' }).click();
    await expect(app().getByText("This can't be undone.")).toBeVisible();
    await app().getByRole('button', { name: 'Make public for good' }).click();
    await expect(nav('🌐 Tech news')).toBeVisible();
    await expect(app().getByRole('button', { name: 'Make public…' })).toHaveCount(0);

    await go(`p=${persona}`);
    await expect(app().locator('.follow-list')).toContainText('Tech news');
  });

  test('a collection created public is public and on the persona page', async () => {
    await go('all');
    await app().locator('.new-collection input[type=text]').fill('Open notes');
    await app().locator('.new-collection').getByLabel("Public (can't be made private later)").check();
    await app().locator('.new-collection').getByRole('button', { name: 'Create' }).click();
    await expect(nav('🌐 Open notes')).toBeVisible();
    await expect(app().getByRole('button', { name: 'Make public…' })).toHaveCount(0);
    await go(`p=${persona}`);
    await expect(app().locator('.follow-list')).toContainText('Open notes');
  });

  test('after a reload: sign-in, collections and stars persist', async () => {
    await page.waitForTimeout(4000); // let the node take the last writes
    await page.goto(APP_URL);
    await expect(app().locator('.me')).toBeVisible();
    await expect(nav('🌐 Tech news')).toBeVisible();
    await go('starred');
    await expect(app().locator('.item-row', { hasText: 'First post' })).toBeVisible();
  });

  test('signing in again (as on another node) opens the private collections with Viso\'s secret', async () => {
    await go('account');
    await app().getByRole('button', { name: 'Sign out' }).click();
    await expect(app().getByRole('button', { name: 'Sign in with Viso' })).toBeVisible();
    await signIn();
    // home is private: its sources' items show only if it opened
    await go('all');
    await expect(app().locator('.item-row', { hasText: 'First post' })).toBeVisible();
    await expect(nav('🌐 Tech news')).toBeVisible();
  });

  test.afterEach(async ({}, info) => {
    if (info.status !== info.expectedStatus) {
      const shown = await app().locator('body').innerText().catch(() => '(unreadable)');
      console.log(`--- the app showed:\n${shown.slice(0, 3000)}\n--- console:\n${problems.slice(-60).join('\n')}`);
    }
  });

  test.afterAll(() => {
    // ignore the node's own noise; fail on panics from our wasm
    expect(problems.filter((p) => p.includes('panicked'))).toEqual([]);
  });
});
