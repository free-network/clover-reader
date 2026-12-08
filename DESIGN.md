# rss-reader — design

A feed reader that runs as a Freenet web app. It follows RSS / Atom / JSON feeds
and native Freenet apps (Freebird, River, Radica, asocial) found in Freenet
contracts, plus clearnet feeds once the clearnet helper (§7, not built yet)
exists. Follows are grouped in **collections**. A collection is either
**private**, meaning it is encrypted and only its owner can read it, or
**public**, meaning anyone can read and follow it. A private collection can be
made public. A public collection can never go back to private. Each collection
belongs to the owner's **Viso persona**, and the user signs in with
[viso-auth](https://github.com/free-network/viso-auth) (`~/viso-auth`).

Parsing reuses `clover-extract` from `~/clover-search`, and feed support is added
there (§4). Its `Doc` already carries title, text, author, timestamp, link and
attachments. It builds for wasm, and `clover-ui`'s reader already renders it safely.

## 1. Platform constraints

These come from clover-search DESIGN §1 and §6, and they shape the design.

| Fact | Consequence |
|---|---|
| A web app runs in a sandboxed iframe that can only reach the local node's WS API. The iframe has an opaque origin, no localStorage, and the node's CSP | The UI can't fetch clearnet feeds, so clearnet needs a native helper (§7). Local state goes in a delegate (§6) |
| Contracts do no I/O, have no clock, and can't read other contracts | Feeds are parsed by the client. The collection contract checks the owner's delegation from the parameters and the state alone (viso-auth works offline) |
| About 1 MB is the practical state size, and anything nobody reads gets dropped | A collection is one small contract. The owner's node stays subscribed to its own collections |
| A connection gets 500 subscriptions | The UI subscribes to the feeds it shows and GETs the rest when they're opened |
| A delegate's key is the hash of its wasm, and a delegate has no RNG | The delegate wasm is committed and old delegates are kept in a legacy list (as in `clover-settings`). The page generates keys and the delegate stores them (as in freewiki) |

## 2. Components

| Crate / place | Role |
|---|---|
| `clover-extract::feed` (upstream, in clover-search) | Turns feed bytes into `Doc`s (§4). Also adds page timestamps to `website.rs` and a `feed` kind, so clover-search indexes feeds |
| `rss-core` | Collection model (CBOR), source URIs, seal/open, the timestamp chain. Used by the UI (wasm) and later by the helper |
| `collection-contract` | Signed by the persona's app key, versioned, private→public one way (§5) |
| `rss-delegate` | Holds the app key, the Viso certificate, read/starred marks and first-seen times (§6) |
| `rss-ui` | Dioxus 0.7.10 web app (the same pin as clover-ui), deployed with `deploy-tool` |
| `rss-bridge` | Clearnet helper. **Documented only, not built** (§7) |

## 3. Sources

```
freenet:<contract>/<path>   a feed file inside a web container (website::read_file)
freenet:<contract>          a contract whose whole state is a feed, or a native app contract
freenet:<name>/<path>       FreeNames, resolved with clover_extract::freenames
https://…                   clearnet: stored and listed, but fetched only by rss-bridge (§7)
```

The UI GETs a Freenet source together with its code and classifies it with
`clover_extract::classify`. What happens next depends on the kind:

- **Web container**: read the file at `<path>` and parse it as a feed (§4).
- **Bare feed state** (the new `feed` kind): parse it as a feed.
- **Native app**: run `clover_extract::read` for that kind. This covers Freebird
  author feeds, River rooms, Radica feeds and asocial threads. Those extractors
  already set `ts`, `author` and `reply_to`, so their items go into the same
  timeline. Replies are threaded with `read::thread`.

Updates arrive through a subscription, so nothing is polled.

**Autodiscovery.** For a bare website contract, the UI first looks in `index.html`
for `<link rel="alternate" type="application/{rss,atom,feed}+xml|json">`. If there
isn't one, it tries `feed.xml`, `rss.xml`, `atom.xml`, `index.xml` and `feed.json`.

## 4. Feed extraction (`clover_extract::feed`)

`feed-rs` 2.4 parses RSS 0.9x/1.0/2.0, Atom, JSON Feed, Media RSS and iTunes. Its
timestamp parser (lenient by default) and its `id_generator` can both be replaced.
Each entry becomes a `Doc`:

- **`item_key`**: the guid or `atom:id`. If the entry has neither, it is
  `blake3(link ‖ title)`, from our own `id_generator`. The default generator uses
  uuid, which isn't stable. The key must not change between fetches, because read
  marks and dedup depend on it.
- **`title`, `text`**: `content` if there is any, otherwise `summary`. It is
  cleaned with ammonia and rendered with `clover_extract::rich`, so no HTML is
  injected.
- **`author`**: the entry's author, otherwise the feed's.
- **`link`**: resolved against `xml:base`, then the feed's link, then the source URI.
- **`attachments`**: enclosures, `media:content` and thumbnails.

**Timestamps.** The reader keeps `Item { doc, ts_source, updated, first_seen }`.
`doc.ts` is the first of these that exists:

1. The entry's published date: `pubDate`, `atom:published`, `dc:date` or `date_published`.
2. The entry's `updated` date. It is also stored separately as `updated`, which
   shows an "edited" marker.
3. The linked Freenet page's own date: `article:published_time`, JSON-LD
   `datePublished`, `<time datetime>` inside `<article>`, or `<meta name="date">`.
   This is added to `website.rs`, which today sets `ts: None` for every page, so
   clover-search results get dates too.
4. The time this reader first saw the item. It is labelled "seen" and is never
   shown as a publish date.

Dates are parsed by feed-rs's lenient parser, plus a fallback for the cases it
misses, built from fixtures. Those cases are zone abbreviations beyond RFC 822
(CEST, …), dates with no time zone (read as UTC and flagged), and localized month
names. A date more than 24 h in the future is still shown, but the item sorts by
its first-seen time. Items that drop out of a feed are kept, because a feed only
shows recent items.

**Tests.** Snapshot `(item_key, ts, ts_source)` across a fixture corpus: WordPress,
Blogger, Hugo, Jekyll, Mastodon, YouTube Atom, Substack, podcasts, plus broken
and dateless feeds.

clover-search's `AGENTS.md` asks for new decisions to be logged in its DESIGN.md
§11. The `feed` kind and page timestamps go there too.

## 5. Identity and collections

### Sign-in (viso-auth, the same flow as freewiki)

1. The page generates an Ed25519 **app key**, and the delegate stores it.
2. "Sign in with Viso": the page redirects to
   `?connect=v1&challenge=wd1.<app key hex>.<nonce>&return=<app url>`.
3. Viso answers with `?viso=ok&pk&sig&challenge&ts`.
4. The page burns the nonce, checks that `ts` is within ±10 min, and keeps the
   `wd1.` **certificate**. The delegate stores it.

`app_path` is `/v1/contract/web/<web-container id>/`. The certificate binds the app
key to this app only.

Writing your own collections needs no badge: the contract uses
`viso_auth::owner_app_key`. A public collection may attach a `Credential` with a
PoH or ghostkey badge. Followers then see "verified person (github)" next to it.
This is shown to them but never required.

### Contract

```
Params: CBOR { persona: [u8; 32], app_path: String, cid: [u8; 16] }
State:  CBOR { version: u64, cert: Cert, visibility: u8, payload: bytes,
               badge: Option<Badge>, sig: [u8; 64] }
```

- **Validate.** `owner_app_key(persona, app_path, cert)` gives the app key. That
  key must have signed `params ‖ version ‖ visibility ‖ payload` (`verify_strict`).
  If `badge` is present, it must pass `Credential::check`.
- **Update.** The new state needs a higher version. **If the current state is
  public, any private state is rejected.** Every peer enforces this, not only
  our UI.
- **Merge.** The highest version wins. On a tie, the lexicographically larger
  `sig` wins, so all peers converge, as with `signed-shard-contract`.
- **Size.** The payload is capped at 512 KB. 1000 feeds take about 100 KB.
- **Dependencies.** The contract links viso-auth, which pulls in `viso-core` (AGPL)
  and freenet-stdlib 0.8 next to 0.12, the same as freewiki's contracts. rss-reader
  is therefore AGPL-3.0-or-later.

A collection's contract id comes from the persona and its `cid`. Anyone can see
that a persona owns a given collection, including a private one, but only the
owner can read a private one. This linking to the persona is deliberate.

### Payload

```
Collection { v: 1, title, description,
             feeds:   [{ source, title?, added }],
             follows: [collection contract id] }
```

- **Private** (`visibility = 0`): the payload is XChaCha20-Poly1305
  `nonce ‖ ciphertext` under the key HKDF(V, "rss v1 collection" ‖ cid). V is the
  persona's vault key, described below. The associated data is
  `params ‖ version ‖ visibility ‖ V's epoch`.
- **Public** (`visibility = 1`): the payload is plaintext CBOR.

### Vault key and devices

Each persona has a random 32-byte **vault key** V, together with an epoch number.
The first device the persona signs in on generates V in the page. Each device
keeps V in its own delegate (§6).

V reaches other devices through a **devices** contract, one per persona:

```
Params: CBOR { persona: [u8; 32], app_path: String, cid: "devices" }
State:  set of Device { cert: Cert, wraps: { epoch: sealed V }, sig }
        set of Revoke { app_key, epoch, sig }
```

- **Merge.** The state only grows, and peers merge it as a set union. A record is
  accepted only if `viso_auth::owner_app_key(persona, app_path, cert)` gives back
  the app key that signed it. A wrap can be added by any device that is already
  a member. A Revoke can be signed by any member.
- **Sealing.** V is sealed to a device's app key the way freewiki's private sites
  do it: X25519 between the Montgomery form of the Ed25519 app key and a fresh
  ephemeral key, then XChaCha20-Poly1305 under a BLAKE3-derived key.
- **Adding a device.**
  1. Device B signs in with Viso and adds `Device { cert_B, wraps: {} }`.
  2. The next time a member device A is online, it seals the current V to B's
     app key and adds the wrap. A shows a notice: "new device signed in".
  3. B opens V and can read every private collection.

  No confirmation step is needed. Only Viso, signing with the persona key, can
  issue `cert_B`, and anyone who could forge that controls the persona anyway.
  While B waits, it can write public collections, and the UI says that private
  ones will appear once another device of the user is online.
- **Removing a device.**
  1. A member adds `Revoke { app_key, epoch }`.
  2. It generates a new V for epoch + 1 and wraps it to every device that isn't
     revoked.
  3. It re-encrypts every private collection under the new V.

  The removed device keeps what it could already read, but nothing newer.
- **If every device is lost**, Export / Import of the delegate (§6) is the only
  way back. Nothing else holds V.

The device list is public. Anyone can see how many devices a persona uses, which
adds to the existing leak that a persona's private collections can be seen to
exist.

### Fixed collections per persona

- **home** (`cid = "home"`, always private). It holds the user's own follows and
  the list of their other collections' `cid`s. The UI never offers to make it
  public.
- **index** (`cid = "index"`, always public). It holds the persona's public
  collections as `follows`. It is written whenever a collection is made public or
  removed. `#p=<persona>` shows it, so you can follow a person through Viso.

### Making a collection public

The collection is re-signed with `visibility = 1`, and the contract id stays the
same. Before that, the UI shows everything that will become public: feeds,
including clearnet URLs, and follows. Any follows of the user's own private
collections are offered for removal, because their ids would be published
otherwise. The collection is then added to **index**.

Afterwards the user can publish an empty public tombstone, but can never make the
collection private again. Followers who already have it keep their copy. Earlier
private versions remain only as ciphertext.

### Following

- Following a source adds it to a private collection, home by default.
- Following a collection adds its contract id to `follows`. A public collection
  can follow collections too, which lets people build curated aggregators.
- The timeline is the union of the user's own sources and the sources of followed
  collections. Follows are resolved transitively up to depth 3, and a visited set
  stops cycles.
- Each public collection shows its owner's Viso name and avatar, read from the
  persona's Viso contract (as in freewiki).

## 6. Local state: `rss-delegate`

This follows the `clover-settings` pattern: committed wasm, keys scoped per web app,
and Export / Import.

- **Stored**: the app key, the certificate, the vault key V with its epoch, read
  and starred marks, and first-seen times. A first-seen time is pruned 90 days after its item has left the feed.
- **Not stored**: items. They are extracted again from the subscribed states the
  node already holds.
- **Export**: a JSON file with the app key, the certificate, V and the marks. It
  is a backup for when every device is lost. A second device normally gets V
  through the devices contract (§5).

Read marks stay local. Syncing them across nodes would need an encrypted state
collection, which is not planned yet.

## 7. Clearnet helper (`rss-bridge`) — documented, not built

The UI can't reach the web (§1). Until the helper exists, clearnet sources can
still be added and they show up in collections, including public ones. They are
marked "clearnet — not fetched" and produce no items.

The planned helper:

- **Activation.** A native Rust binary on the user's machine. It fetches only when
  the user both turns on a `clearnet` setting and runs the helper. The dialog for
  that setting warns that each fetch reveals the user's IP and their interest in
  the feed to the site.
- **Keys.** It reads the app key, the certificate and V from the delegate's export file.
  It decrypts the user's collections to collect clearnet URLs.
- **Fetching** (reqwest):
  - https only
  - ETag / If-Modified-Since, honouring `ttl` / `skipHours`
  - at most one request per host every 15 min
  - a 5 MB cap, a 30 s timeout, at most 5 redirects
  - an optional proxy (e.g. Tor SOCKS5)
- **Mirrors.** It writes each feed's raw bytes to a private `collection-contract`
  state with `cid = blake3(url)[..16]`. The network sees only ciphertext. The UI
  reads mirrors like any other Freenet source, so there is one extraction path.
- **Public mirrors** (off by default). The owner of a public collection could let
  their helper publish plaintext mirrors, so followers without clearnet still get
  the items. This republishes third-party content, so it is the user's call.

## 8. UI

The UI works like clover-ui:

- The node connection reconnects on its own.
- A Web Worker decodes large archives.
- Text goes through the `rich` renderer, and HTML content goes in sandboxed
  `srcdoc` iframes.

Screens:

- **Header**: "Sign in with Viso", then the persona's name and avatar.
- **Sidebar**: collections (🔒 private, 🌐 public) and their sources, with unread counts.
- **Timeline**: sorted by `ts`. It shows where each date came from ("seen" or
  "edited") and threads native-app replies.
- **Add source**: takes a `freenet:` address, a FreeNames address or an `https:`
  URL, and runs autodiscovery.
- **Collection page**: "Make public…" with an irreversible confirmation, a share
  link `#c=<contract id>`, a Follow button, and the owner's Viso profile and badge.

## 9. Build order

1. `clover-extract`: a `feed` module and `feed` kind, page timestamps in
   `website.rs`, and the fixture corpus (in the clover-search repo).
2. `rss-core`: model, seal/open and the timestamp chain, with tests.
3. `collection-contract` and the devices contract: tests for the owner cert, the
   one-way rule, merge convergence, and adding and revoking devices.
4. `rss-delegate`.
5. UI: Viso sign-in, home collection, Freenet feeds, timeline and reader.
6. Collections: create, follow, make public, the index and persona pages.
7. Native app sources through `clover_extract::read`.
8. Deploy with `deploy-tool`.

The clearnet helper (§7) comes later, on request.

## 10. Open questions

- A vault key derived from a deterministic persona signature, so a new device
  wouldn't need another device to be online. This needs Viso to support an
  app-scoped signing request, which its connect flow doesn't offer today
  (unverified against Viso's source).

## 11. Decisions log

- 2026-12-08: the clearnet helper is documented but not built for now.
- 2026-12-08: native Freenet app kinds are followable sources.
- 2026-12-08: feed extraction lives upstream in `clover-extract`.
- 2026-12-08: collections are linked to the user's Viso persona, and sign-in uses viso-auth.
- 2026-12-08: private collections are encrypted under a vault key per persona,
  passed to new devices through a devices contract. Export / Import is only for
  when every device is lost.
