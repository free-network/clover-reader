# Clover Reader — design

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
| A delegate's key is the hash of its wasm, and a delegate has no RNG | The delegate wasm is committed (`ui/contracts/`) and rebuilt only on purpose (`scripts/build-wasm.sh`); a rebuild means a new, empty delegate, so the outgoing one must then be kept in a legacy list as in `clover-settings`. The page generates keys and the delegate stores them (as in freewiki) |

## 2. Components

| Crate / place | Role |
|---|---|
| `clover-extract::feed` (upstream, in clover-search) | Turns feed bytes into `Doc`s (§4). Also adds page timestamps to `website.rs` and a `feed` kind, so clover-search indexes feeds |
| `clover-reader-core` (`core/`) | Contract parameters, the collection and devices rules both contracts enforce, source URIs; feature `client`: sealing and key wrapping. Used by the contracts, the UI (wasm) and later the helper |
| `clover-reader-collection-contract` (`collection-contract/`) | Signed by the persona's app key, versioned, private→public one way (§5) |
| `clover-reader-devices-contract` (`devices-contract/`) | A persona's devices and vault key wraps (§5) |
| `clover-reader-delegate` (`delegate/`) | Per-app key-value store: the app key, the Viso certificate, vault keys and marks (§6) |
| `clover-reader-ui` (`ui/`) | Dioxus 0.7.10 web app (the same pin as clover-ui), deployed with `deploy-tool`; depends on `clover-extract` by path (`../clover-search`) |
| `clover-reader-bridge` | Clearnet helper. **Documented only, not built** (§7) |

## 3. Sources

```
freenet:<contract>/<path>   a feed file inside a web container (website::read_file)
freenet:<contract>          a contract whose whole state is a feed, or a native app contract
freenet:<name>/<path>       FreeNames, resolved with clover_extract::freenames
https://…                   clearnet: stored and listed, but fetched only by clover-reader-bridge (§7)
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
- **`title`, `text`**: `content` if there is any, otherwise `summary`, turned
  from HTML into Markdown (`feed::html_to_markdown`: scripts, styles and frames
  dropped, text escaped). The UI draws it with `clover_extract::rich`'s Markdown
  tree, so no HTML is ever injected. Entries without a title (Mastodon) show
  their first words.
- **`author`**: the entry's author, otherwise the feed's.
- **`link`**: resolved against `xml:base`, then the feed's link, then the source URI.
  A link into some node's web gateway (`http(s)://<host>/v1/contract/web/<id>/…`,
  which static site generators bake in from their publisher's base URL, as the
  Freenet blog's Hugo feed does) becomes `freenet:<id>/…`: the gateway is the
  publisher's node, not the reader's.
- **`attachments`**: enclosures, `media:content` and thumbnails.

**Timestamps.** The UI keeps `Item { doc, ts, ts_source, updated, sort_ts, kept }`
(`ui/src/feeds.rs`). The date is the first of these that exists:

1. The entry's published date: `pubDate`, `atom:published`, `dc:date` or `date_published`.
2. The entry's `updated` date. It is also stored separately as `updated`, which
   shows an "edited" marker.
3. The linked Freenet page's own date (`website::page_date`):
   `article:published_time`, `og:published_time`, JSON-LD `datePublished`,
   `<time datetime>` inside `<article>`, `<meta name="date">`, `DC.date` or
   `dcterms.created`. Website page docs carry it too, so clover-search results
   get dates. The UI looks up at most 20 linked pages per load and remembers
   what it found in the source's marks (§6).
4. The time this reader first saw the item. It is labelled "seen" and is never
   shown as a publish date.

Dates are parsed by feed-rs's lenient parser, plus a fallback for the cases it
misses, built from fixtures. Those cases are zone abbreviations beyond RFC 822
(CEST, …), dates with no time zone (read as UTC and flagged), and localized month
names. A date more than 24 h in the future is still shown, but the item sorts by
its first-seen time. A feed only shows recent items: an item that drops out of
it disappears from the timeline, unless it is starred, in which case its doc is
kept in the marks (§6) and shown as "no longer in the feed".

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
Params: CBOR { persona: [u8; 32], app_path: String, cid: bytes (1..=32) }
State:  CBOR { version: u64, cert: Cert, visibility: u8, payload: bytes,
               badge: Option<Badge>, sig: bytes }
```

`cid` is 16 random bytes, or `"home"`, `"index"` or `"devices"` (the devices
contract shares the parameters). Parameters must be canonical CBOR.

- **Validate.** `owner_app_key(persona, app_path, cert)` gives the app key. That
  key must have signed `"clover-reader-collection-v1" ‖ params ‖ version ‖ visibility ‖
  badge ‖ payload` (`verify_strict`; the badge is signed so nobody can strip
  it). If `badge` is present, it must pass `Credential::check`.
- **Merge.** States are totally ordered by `(visibility, version, sig)` and a
  merge keeps the greater. Public sorts above private, so **once any public
  state exists, every peer ends up with a public one, whatever order states
  arrive in, and no private state can replace it**. A rule like "reject private
  if the current state is public" would not converge (a peer that saw a newer
  private state first would keep it); the order does, and every peer enforces it.
- **Summary and delta.** The summary is `visibility ‖ version ‖ sig`; the delta
  is the whole state when it is greater, and is applied like a state.
- **Versions.** A write uses `max(previous + 1, now in ms)`, so two devices'
  writes are ordered by time. The last writer wins per collection.
- **Size.** The payload is capped at 512 KB, about 5000 sources.
- **Dependencies.** The contract links viso-auth, which pulls in `viso-core` (AGPL)
  and freenet-stdlib 0.8 next to 0.12, the same as freewiki's contracts. clover-reader
  is therefore AGPL-3.0-or-later.

A collection's contract id comes from the persona and its `cid`. Anyone can see
that a persona owns a given collection, including a private one, but only the
owner can read a private one. This linking to the persona is deliberate.

### Payload

```
Collection { v: 1, title, description,
             sources: [{ uri, title?, added }],
             follows: [collection contract id],
             own:     [cid hex]            // home only }
```

- **Private** (`visibility = 0`): the payload is `vault id (8) ‖ nonce (24) ‖
  ciphertext`, XChaCha20-Poly1305 under
  `blake3::derive_key("clover-reader v1 collection key", V ‖ cid)`. V is the persona's
  vault key, described below. The associated data is
  `params ‖ version ‖ visibility ‖ vault id`.
- **Public** (`visibility = 1`): the payload is plaintext CBOR.

### Vault key and devices

Each persona has random 32-byte **vault keys** V, each named by its id
`blake3::derive_key("clover-reader v1 vault id", V)[..8]`. The first device the persona
signs in on generates one in the page. Each device keeps the vault keys it holds
(its keyring) in its own delegate (§6).

Vault keys reach other devices through a **devices** contract, one per persona
(`clover_reader_core::devices`):

```
Params: CBOR { persona: [u8; 32], app_path: String, cid: "devices" }
State:  CBOR [Record { by: app key, body, sig }], ordered by record hash
body:   Device { cert }                       // an app key joins
        Vault  { id, seq }                    // a vault key is announced
        Wrap   { to, vault, epk, nonce, ct }  // a vault key sealed to a device
        Revoke { app_key }                    // a device is removed
```

- **Rules.** Every record is signed by its `by` key over
  `"clover-reader-devices-v1" ‖ params ‖ by ‖ body`. A `Device` record's key must be the
  one its certificate names (`owner_app_key`); every other record must be signed
  by a device. A `Revoke` is only valid from a device whose newest certificate
  is **newer** than the revoked one's: a stolen device can't remove the devices
  that replaced it. At most 64 devices and 2048 records.
- **Merge.** The state only grows, and peers merge it as a set union. Every
  rule only asks whether some record exists, so adding records never makes a
  valid state invalid, and all peers converge. The summary is a hash of the
  record ids; the delta is the whole state when they differ.
- **Reading.** Readers ignore every record signed by a revoked device. The
  **current** vault key is the greatest `(seq, id)` announced by a device that
  isn't revoked. A wrap is accepted only if the key it opens to matches its id.
- **Sealing.** V is sealed to a device's app key the way freewiki's private sites
  do it: X25519 between the Montgomery form of the Ed25519 app key and a fresh
  ephemeral key, then XChaCha20-Poly1305 under a BLAKE3-derived key.
- **What each device does** whenever the devices state changes
  (`ui/src/vault.rs`): add its own `Device` record if missing; open the wraps
  addressed to it; if there is no current vault key, or a revoked device holds
  a wrap of it, make a new one (`seq` = highest + 1) and wrap it to itself; then
  wrap **every** vault key it holds to every active device that lacks it. Two
  devices that both made a first vault key at once therefore end up holding
  both, and agree on the current one.
- **Adding a device.**
  1. Device B signs in with Viso and adds its `Device` record.
  2. The next time a device A that holds the keys is online, it wraps them to
     B's app key.
  3. B opens them and can read every private collection.

  No confirmation step is needed. Only Viso, signing with the persona key, can
  issue `cert_B`, and anyone who could forge that controls the persona anyway.
  While B waits, it can write public collections, and the UI says that private
  ones will appear once another device of the user is online.
- **Removing a device** (Devices page, only for devices that signed in earlier).
  1. A device adds `Revoke { app_key }`.
  2. The revoked device held the current key, so a device makes a new one and
     wraps it to every device that isn't revoked.
  3. Devices re-encrypt every private collection sealed under an older key
     with the current one.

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

## 6. Local state: `clover-reader-delegate`

This follows the `clover-settings` pattern: committed wasm, keys scoped per web app,
and Export / Import.

- **Stored**: `identity` (persona, app key, certificate, badge), `vault` (the
  keyring), and per source `m:<blake3(uri) prefix>`: read marks, starred items
  (whole, so they outlive the feed's window), first-seen times, and linked
  pages' dates. A first-seen time is pruned 90 days after its item has left the
  feed. `marks` lists the sources with marks, for export.
- **Not stored**: other items. They are extracted again from the contracts.
- **Export** (Devices page): a JSON file with the identity, the keyring and the
  marks. It is a backup for when every device is lost. A second device normally
  gets the vault keys through the devices contract (§5). Import checks the
  certificate is for this app, stores everything and reloads.

Read marks stay local. Syncing them across nodes would need an encrypted state
collection, which is not planned yet.

## 7. Clearnet helper (`clover-reader-bridge`) — documented, not built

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

The node connection works like clover-ui's (`ui/src/node.rs`): it reconnects in
the background, retries GETs, registers the delegate and waits for the node's
confirmation, and resubscribes after a reconnect. Subscription notifications go
through a channel into the Dioxus runtime. Items are Markdown drawn by the
`rich` renderer (`ui/src/rich.rs`); Freenet images load on click from the node,
web images and links open outside. Contracts are decoded on the page.
ponytail: no Web Worker yet; add clover-ui's when a big site stalls the page.

Routes live in the URL's `#…`: `all`, `starred`, `s=<source uri>`,
`c=<collection id>`, `p=<persona hex>`, `devices`, `add`, each with an optional
`&i=<item>` for the reader.

- **Header**: "Sign in with Viso", then the persona's name and avatar, and Devices.
- **Sidebar**: All items and Starred with unread counts, your collections
  (🔒 private, 🌐 public), a "New collection" field, and followed collections.
- **Timeline and reader**: sorted as in §4, each date labelled ("seen",
  "page date", "updated", "edited"); mark all read; star; the reader shows the
  text, attachments, the original link and native-app reply threads.
- **Add source**: a `freenet:` address, a FreeNames address or an `https:` URL
  into a chosen collection; autodiscovery for websites; following a collection
  by its share link. Without signing in, a source can still be opened.
- **Collection page**: owner's Viso profile and badge, sources with their status,
  follows, Edit, "Make public…" with the irreversible confirmation (lists
  clearnet URLs, offers to drop follows of private collections), Delete, copy
  share link, Follow / Unfollow.
- **Persona page**: the persona's index, with Follow buttons.
- **Devices page**: this persona's devices, vault key status, Revoke, backup
  export / import, sign out.

## 9. Build, test, deploy

Everything in steps 1–7 of the original build order is built; the clearnet
helper (§7) comes later, on request.

- Dev shell: clover-search's (`nix develop ~/clover-search`), which pins dx
  0.7.10 and wasm-bindgen-cli 0.2.118.
- `cargo test`: clover-reader-core (collections, devices, sealing, sources), both
  contracts through their interface, the delegate. Feed extraction is tested in
  clover-extract.
- `scripts/build-wasm.sh`: rebuilds the contract and delegate wasm in
  `ui/contracts/`. Their hashes are contract and delegate keys: rebuild only on
  purpose.
- `scripts/e2e.sh`: a Playwright test (`ui/tests/e2e`) against a throwaway
  `freenet local` node: sign-in (the test plays Viso), vault key and home,
  a website source with autodiscovery and both kinds of dates, read and star,
  a collection made public, the persona page, and everything after a reload.
- `scripts/e2e-network.sh [app id]`: a read-only Playwright test against your own
  node and the deployed app: it opens the Freenet blog's real feed
  (`freenet:CaK7kGohya2cLhoXQTLgBsrjDVLZKszD6ktexjRSaXCf/index.xml`) without
  signing in.
- `deploy-tool deploy` publishes the UI (`deploy.toml`, project id
  `clover-reader`): keep the key, or the app path and every collection move.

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
- 2026-12-08: the one-way rule is a merge order, `(visibility, version, sig)`,
  instead of "reject private after public", which would not converge.
- 2026-12-08: a revoke is only valid from a device with a newer Viso
  certificate than the revoked one.
- 2026-12-08: items that leave a feed are kept only when starred.
- 2026-12-08: the end-to-end test is a Playwright test.
