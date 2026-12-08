# rss-reader — design (draft)

A feed reader that runs as a Freenet web app. It follows RSS / Atom / JSON feeds
that live in Freenet contracts and, only if the user turns it on, feeds on the
clearnet. Follows are grouped in **collections**, which are either **private**
(encrypted, readable only by their owner) or **public** (readable and followable
by anyone). A private collection can be made public. A public one can never be
made private again.

Feed and page parsing reuses `clover-extract` from `~/clover-search`. Its `Doc`
already carries title, text, author, timestamp, link and attachments, it builds
for wasm, and `clover-ui`'s reader already renders it safely.

## 1. Platform constraints

These come from clover-search DESIGN §1 and §6, and they shape the design.

| Fact | Consequence |
|---|---|
| A web app runs in a sandboxed iframe whose only connection is the local node's WS API (opaque origin, no localStorage, node CSP) | The UI can't fetch clearnet feeds, so clearnet needs a native helper (§7). Local state goes in a delegate (§6) |
| Contracts do no I/O and don't parse anything for clients | Feeds are parsed in the client, by `clover-extract` compiled to wasm |
| ~1 MB is the practical state size, and anything nobody reads is dropped | A collection is a single small contract. The owner's node stays subscribed to its own collections |
| A connection gets 500 subscriptions | The UI subscribes to the feed contracts it shows and GETs the rest when they're opened |
| A delegate's key is the hash of its wasm | Commit the delegate wasm and keep a legacy-delegate list, as `clover-settings` does |

## 2. Components

| Crate / place | Role |
|---|---|
| `clover-extract::feed` (upstream, in clover-search) | Turns feed bytes into `Doc`s (§4). Adds page timestamps to `website.rs` |
| `rss-core` | Collection model (CBOR), key derivation, seal/open, source URIs, timestamp resolution. Used by the UI (wasm) and the bridge |
| `collection-contract` (in `~/freenet-shared`, next to `signed-shard-contract`) | A signed, versioned collection state with a one-way private→public flag (§5) |
| `rss-delegate` | Holds the seed, settings, read/starred marks and first-seen times (§6) |
| `rss-ui` | Dioxus 0.7.10 web app (same version pin as clover-ui), deployed with `deploy-tool` |
| `rss-bridge` | Optional native binary that fetches clearnet feeds into encrypted mirror contracts (§7) |

## 3. Feed sources

```
freenet:<contract>/<path>   a file inside a web container (website::read_file)
freenet:<contract>          a contract whose whole state is the feed
freenet:<name>/<path>       FreeNames, resolved with clover_extract::freenames
https://…                   clearnet, fetched only when enabled (§7)
```

For a Freenet source, the UI GETs the contract with its code. If the state has the
web container layout, it reads the file at `<path>`; otherwise it parses the whole
state. Updates arrive through a subscription, so there's no polling.

**Autodiscovery.** For a bare website contract, the UI looks for
`<link rel="alternate" type="application/{rss,atom,feed}+xml|json">` in `index.html`,
then tries `feed.xml`, `rss.xml`, `atom.xml`, `index.xml` and `feed.json`.

## 4. Extraction

`feed-rs` 2.4 parses RSS 0.9x/1.0/2.0, Atom, JSON Feed, Media RSS and iTunes. It has
a lenient timestamp parser, which can be replaced, and an `id_generator`, which can
also be replaced. Each entry maps to a `clover_extract::Doc`:

- **`item_key`**: the guid or `atom:id`. If the entry has neither, use
  `blake3(link ‖ title)` from our own `id_generator` (the default uses uuid, which
  isn't stable). The key has to stay the same across fetches because read marks
  and dedup depend on it.
- **`title`, `text`**: `content` if present, otherwise `summary`, cleaned with
  ammonia and rendered with `clover_extract::rich` (no HTML is injected).
- **`author`**: the entry's author, otherwise the feed's author.
- **`link`**: resolved against `xml:base`, then the feed's link, then the source URI.
- **`attachments`**: enclosures, `media:content` and thumbnails.

**Timestamps (the "properly" part).** The reader keeps
`Item { doc, ts_source, updated, first_seen }`. `doc.ts` is the first value found in
this chain:

1. The entry's published date (`pubDate`, `atom:published`, `dc:date`, `date_published`).
2. The entry's `updated` date (also stored separately as `updated`, to show an "edited" marker).
3. If the entry links to a Freenet website page, that page's own date:
   `article:published_time`, JSON-LD `datePublished`, `<time datetime>` inside
   `<article>`, or `<meta name="date">`. This goes into `website.rs`, which today
   sets `ts: None` for every page, so clover-search's results get dates too.
4. The time this reader first saw the item. It's labelled "seen" and never shown
   as a publish date.

The parser is feed-rs's lenient one, plus a fallback built from fixtures for the
cases it misses: zone abbreviations beyond RFC 822 (CEST, …), dates without a time
zone (read as UTC and flagged), and localized month names. A date more than 24 h
in the future is still shown, but the item is sorted by its first-seen time. Items
that drop out of a feed are kept, because a feed is only a window onto recent items.

**Tests.** Snapshot `(item_key, ts, ts_source)` against a fixture corpus:
WordPress, Blogger, Hugo, Jekyll, Mastodon, YouTube Atom, Substack, podcasts, plus
broken and dateless feeds.

## 5. Collections

```
Collection { v: 1, title, description,
             feeds:   [{ source, title?, added }],
             follows: [collection contract id] }
```

**Keys.** Everything derives from one 32-byte user seed. A collection gets a random
16-byte `cid`, and from it:

- signing key = HKDF(seed, "rss v1 collection ed25519" ‖ cid)
- content key = HKDF(seed, "rss v1 collection key" ‖ cid)

Each collection therefore has its own key. Two collections can't be tied to the
same user, and making one public reveals nothing about the others.

**`collection-contract`** is `signed-shard-contract` plus a visibility byte:

- Params: `[collection vk: 32]`
- State: `[version u64 BE][sig 64][visibility u8][payload]`
- The signature is ed25519 `verify_strict` over `params ‖ version ‖ visibility ‖ payload`.
- `visibility = 0` (private): the payload is XChaCha20-Poly1305
  `nonce ‖ ciphertext` under the content key, with AAD = `params ‖ version ‖ visibility`.
- `visibility = 1` (public): the payload is plaintext CBOR.
- An update needs a higher version. **If the current state is public, any
  private state is rejected.** Every peer enforces this, not only our UI.
- Merge order is the same as signed-shard. The payload is capped at 512 KB, which
  holds about 1000 feeds in roughly 100 KB.

**Making a collection public** re-signs the same contract with
`visibility = 1`, so the contract id doesn't change. Before doing it, the UI shows
everything that will become public: feeds, including clearnet URLs, and follows.
Any follows that point at the user's own private collections are offered for
removal, because their ids would otherwise be published. The user can later
publish an empty public tombstone, but can't make the collection private again,
and followers who already have it keep their copy. Earlier private versions stay
as ciphertext, and the key is never published.

**Following.**

- On first run the user gets a private **home** collection with
  `cid = HKDF(seed, "home")`. It's deterministic, so the seed alone restores everything.
- Following a feed adds it to a private collection (home by default).
- Following a collection adds its contract id to `follows`. A public collection
  may follow other collections too, which makes curated aggregators possible.
- The timeline is the union of the user's own feeds and the feeds of followed
  collections. Follows are resolved transitively up to depth 3, keeping a set of
  visited ids so cycles stop.
- Clearnet feeds inside a followed collection are listed but not fetched unless
  clearnet is enabled.

## 6. Local state: `rss-delegate`

This follows the `clover-settings` pattern: committed wasm, keys scoped per web app,
and Export / Import.

- **Stores**: the seed, settings (`clearnet`, default `false`), read and starred
  marks, and first-seen times. First-seen times are pruned when an item has been
  gone from its feed for 90 days.
- **Not stored**: items. They're re-extracted from the node, which already holds
  the subscribed states.
- **Export**: a JSON file holding the seed, settings and marks. Importing the seed
  on another node restores every collection, starting from home.

Read marks are local only, for now. Syncing them would need an encrypted
state contract.

## 7. Clearnet (opt-in)

The UI can't reach the web (§1), so clearnet goes through `rss-bridge`, a native
Rust binary on the user's machine.

- It runs only when the user both sets `clearnet = true` and starts the bridge.
  Otherwise clearnet feeds show as "clearnet — disabled". Every clearnet fetch
  exposes the user's IP and their interest in that feed to the site; the toggle's
  dialog says so.
- The bridge reads the seed from the delegate's export file. It decrypts the
  user's collections to find clearnet URLs and fetches them with reqwest:
  https only, ETag / If-Modified-Since, honouring `ttl` / `skipHours`, at most
  one request per host per 15 min, 5 MB cap, 30 s timeout, at most 5 redirects.
  An optional proxy setting (e.g. Tor SOCKS5) is available.
- Each feed's raw bytes go into a **mirror**. A mirror is a private
  `collection-contract` state whose key comes from HKDF(seed, "rss v1 mirror" ‖ url).
  The network sees only ciphertext, and the UI reads mirrors like any Freenet
  source, so there's a single extraction path.
- **Public mirrors** (later, off by default): the owner of a public collection
  could let their bridge publish plaintext mirrors, so followers without clearnet
  still get the items. This republishes third-party content, so it's the user's
  call.

## 8. UI

- Built like clover-ui: node connection with reconnect, a Web Worker for decoding
  large archives, the `rich` renderer, and sandboxed `srcdoc` iframes for HTML content.
- **Sidebar**: collections (🔒 private, 🌐 public) and their feeds, with unread counts.
- **Timeline**: sorted by `ts`. Each item shows where its date came from
  ("seen" or "edited").
- **Add feed**: paste a `freenet:`, FreeNames or `https:` address, with autodiscovery.
- **Collection page**: "Make public…", which needs an irreversible confirmation;
  a share link `#c=<contract id>`; and a Follow button.

## 9. Build order

1. `clover-extract::feed` and page timestamps in `website.rs`, with the fixture corpus (clover-search repo).
2. `rss-core`: model, keys, seal/open and timestamp chain, with tests.
3. `collection-contract` in freenet-shared, with tests for the one-way rule and for merge convergence.
4. `rss-delegate`.
5. UI: home collection, Freenet feeds, timeline, reader.
6. Collections: create, follow, make public.
7. `rss-bridge` and clearnet mirrors.
8. Deploy with `deploy-tool`.

## 10. Open questions (proposed default in bold)

1. Clearnet: **native bridge + encrypted mirror contracts**, or make the whole
   reader a native (Dioxus desktop) app that fetches directly?
2. Native Freenet kinds (Freebird authors, River rooms, Radica, asocial threads)
   as followable sources? They're nearly free through `clover_extract::read`.
   **Yes, after step 6.**
3. Depth of transitive follows: **3**.
4. Where the feed module lives: **upstream in clover-extract**, so clover-search
   can index feeds too, or only in this repo?
5. Collection identity: **per-collection keys, unlinkable**, or one user key shown
   as the author of every public collection?
