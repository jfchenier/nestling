# Nestling — context for Claude Code

Self-hosted, open-source replacement for the **Nara Baby** tracker app (which went from free to paid).
Built from a reverse-engineered Nara API (a Python wrapper around Nara's Firebase backend).

**Privacy:** never put the owner's name, email, the live server's domain or any other personal or
private URL in code, docs, commits or screenshots. Use `nestling.example.com` and generic wording
("the owner"). The one exception: this repository's GitHub URL and account name (e.g. the
`ghcr.io/jfchenier/nestling` registry image).

## Status (2026-10-10)

- Server: `cargo test` green (37 tests), one cosmetic clippy warning (`nara_csv.rs`, complex type).
  Runs in Docker on the owner's home server (Portainer stack from `ghcr.io/jfchenier/nestling:latest`).
  The Nara CSV import is verified on a real export; the Nara *account* import is not yet tried.
- App (`app/`, Flutter): web build tested end-to-end in headless Chromium against the real server.
  CI builds the APK for tagged GitHub Releases (v0.1.0 to v0.2.1 so far); notifications,
  serverless sync and Drive are not yet tried on real phones.

## Working agreement

- For change requests: change the code and test it (analyze, tests, browser check), then commit
  and push. **Don't** start a GitHub release or redeploy Portainer unless the owner asks for it.

## Decisions already made (don't revisit without asking)

- Order of work: **server API first**, then a **web app (PWA)**, then a **native mobile app**.
- Client: **Flutter**, one codebase for web (served by the server) and Android. Nestling's own
  airy design (the owner did *not* want a Nara copy); the one thing taken from Nara is the home **activity
  cards** — two per row, fixed order (Feed·Sleep / Diaper·Pump / Growth·Health / Routine·Firsts),
  colored header band + a labelled History button (Charts, Book), **tap the card to log** (no floating +). Timers: big
  Left/Right circles (nursing) or one big button; editable start time and durations (pencils);
  ✕ closes while the timer keeps running, Save in the top bar, Delete at the bottom. Forms:
  sheet with icon + title, label/value rows, big Save. **Own palette** ("nursery garden": oat
  neutrals, eucalyptus accent, earthy pastels per activity; **no baby pink / baby blue**, nothing
  copied from Nara). **Light + dark themes** (dark uses darker activity shades). Platform
  sans-serif, bold titles (`serifStyle()` is the historic name). Filled Material icons on colored
  circles (`BlobIcon`), no copied artwork.
- Languages: English, French, Spanish, Russian (follows the phone; Settings → Language). Every UI text goes in
  `app/lib/l10n/app_{en,fr,es,ru}.arb` and is read via the global `l10n` (`app/lib/l10n/l10n.dart`);
  never hard-code English in a screen. gen-l10n orders a message's parameters **alphabetically**
  (`"{start}–{end}"` → `foo(end, start)`): check the generated signature. Saved values stay English
  keys/names; show them translated (`cap()`, book ideas, tooth names). Server errors stay English.
- Colors: always via `context.pal` (`AppColors` theme extension) and `Kind.on(pal)` for text/marks;
  never hard-code a color in a screen.
- Server in **Rust**: axum 0.8, sqlx 0.8 (SQLite, runtime queries — no `query!` macros, so no
  DATABASE_URL needed at build time), tokio. Single binary + one SQLite file.
- Hosting: **home server / NAS via Docker** (`docker compose up -d --build`).
- Multi-tenant: any number of caregivers and children. Family = sharing unit; invites by short code.
  Roles: `owner`, `caregiver`, `book_viewer` (book only, read-only, e.g. grandparents: milestone and
  growth entries, children without medicines/reminders; `auth::require_member` / `child_access`
  refuse them, `member_role` / `child_book_access` let them read). Owners change roles
  (`PATCH /families/{id}/members/{user_id}`). Connected apps (role and user `kind` `integration`,
  e.g. Home Assistant): non-person members an owner adds under Family → Connected apps
  (`/families/{id}/integrations`, `src/routes/integrations.rs`); a token only, no sign-in, only the
  routes in `auth::integration_may`; their entries carry their name. Not in `members` or `/admin/users`.
  The integration itself lives in the separate `jfchenier/nestling-homeassistant` repository.
  Assistants (Claude) connect through `src/mcp.rs` (`POST /mcp`, stateless MCP; each tool is a call
  to the REST API with the caller's token) and `src/oauth.rs` (OAuth 2.1 + PKCE, dynamic client
  registration; an owner signs in on a server-rendered page and the token is a connected app named
  after the client). Public address: `NESTLING_PUBLIC_URL`, else the proxy's forwarded headers.
- Optional **single sign-on** (OpenID Connect, e.g. Pocket ID; `src/sso.rs`, app `app/lib/sso/`): on when
  `NESTLING_OIDC_ISSUER` + `NESTLING_OIDC_CLIENT_ID` are set; password sign-in stays. The server does the code
  flow (PKCE, nonce; ID token taken from the token endpoint over TLS, signature not checked), links the
  provider's `sub` (`user_identities`) to the account with the same verified email, and sends the browser
  back to the web page or `io.github.jfchenier.nestling://sso` with a one-time `sso_code` the app trades
  with its own verifier (`/auth/sso/token`). New accounts only for the first (admin), the provider's sign-up
  (`NESTLING_OIDC_<ID>_SIGNUP`, default `NESTLING_OIDC_SIGNUP`) or open registration. Several providers: `NESTLING_OIDC_PROVIDERS=a,b` + `NESTLING_OIDC_A_ISSUER`, ….
  `NESTLING_PASSWORD_LOGIN=false` (only with a provider) refuses password login/register, lets admins add
  accounts without a password, and the OAuth page (`oauth.rs`) then signs in with SSO only (verifier in a
  cookie). Android link handling (`MainActivity.kt`) not yet tried on a real phone.
- Accounts: the first account on a server is the **admin**; sign-up is then closed
  (`NESTLING_OPEN_REGISTRATION` default false) and admins create accounts (`/admin/users`, app:
  Settings → Users). Recovery CLI: `nestling set-password <email> <pw>`, `nestling make-admin <email>`.
- v1 scope: feed, sleep, diaper, growth, health + Nara import. Pump/activity/milestone/note exist
  too so the Nara import loses nothing.
- API should be **friendlier than Nara's**: metric units only (mL, g, cm, °C, seconds) — clients
  convert for display using the user's `units` preference; times accepted as `"now"`, local
  (`"2026-10-08T14:30"`, interpreted in family tz) or RFC 3339; responses in family tz.
  One write per action (no Nara-style double write to `trackz` + `instreamz`).

## Layout

- `src/model.rs` — event `Details` enum (serde internally tagged by `type`, flattened into
  `EventInput`/`EventOut`) + validation.
- `src/routes/` — accounts, families (members, invites), children, events (CRUD, list, sync),
  timers (breastfeed/pump/sleep with segments; `PATCH` corrects start/durations; stop → event;
  `POST /events/{id}/continue` turns a saved entry back into a running timer — the Continue button on an entry's edit sheet), insights (summary, trends, SSE
  stream), import (Nara), export (CSV), admin (accounts), sync (offline push).
- `src/trends.rs` — pure daily stats (day/night split by the family's `day_start`/`day_end`, 06–18 local by
  default; app: Settings → Day and night), sleep split at midnight; `previous` = the period before.
- `src/nara.rs` — Nara Firebase login/fetch + `convert()` of tracks. Quantities are
  `Num / 10^Exp` in `Unit` (same as the wrapper's trends.py).
- `src/nara_csv.rs` — Nara's CSV export (`Type`, `[<Type>] <field>` columns, `_activityKey` = same
  `t-…` id as the API). Both importers feed `routes/import.rs::apply()` (child mapping, upsert on
  `source_id`). Check against a real export with
  `NARA_CSV=export.csv cargo test real_export -- --ignored --nocapture` (never commit real exports).
- `migrations/0001_init.sql`, `tests/api.rs` (end-to-end with in-memory SQLite), `docs/API.md`.
- `docs/openapi.yaml` — OpenAPI 3.0 description of the API, built into the binary and served at
  `/api/v1/openapi.yaml`. **Any route or response change updates it and `docs/API.md` too**;
  `tests/openapi.rs` fails when a route/method in `src/routes/mod.rs` is missing from the spec (it
  doesn't check bodies, so keep schemas in step by hand).
- `app/` — Flutter client; see `app/README.md` for its layout. `AppState` (`app/lib/state.dart`)
  holds the session and home data and refreshes on SSE `change` events.
- Potty trips are `diaper` events with `potty` (`sat_dry`/`success`/`accident`; `wet`/`dirty` = pee/poo),
  counted apart from diapers in Trends. Medicines, activities and solid foods are picked from lists
  (`app/lib/widgets/medicine_picker.dart`): the child's past entries first (custom names included), then common ones.

## Watch out for

- axum 0.8 extractor traits use native `async fn` (no `#[async_trait]`); paths use `{id}`.
- `Option<T>` is not usable as an optional body extractor in axum 0.8 — optional bodies are read
  as `Bytes` and parsed manually (invites, timer switch/resume/stop).
- serde `flatten` + internally tagged enum on `EventInput` / `EventOut`.
- Closure coercions in `trends.rs` (`avg(&|d| ...)` with `&dyn Fn(&DayStats) -> f64`).
- Argon2 salt uses `rand::rngs::OsRng` (rand 0.8 / rand_core 0.6 to match password-hash 0.5).
- Tests use `sqlite::memory:` with `max_connections(1)` — a second connection would see an empty DB.

## Unverified assumptions about Nara data (check with a dry-run import on the real account)

- Num/Exp decoding is right for data written by the app; records written by the old Python
  wrapper may be off by 10x (its bottle/pump/growth writers used inconsistent exponents).
- Deleted tracks are assumed to carry `deleted: true` or `deleteDt`.
- `sync2` with `prevSyncKey: null` is assumed to return the full history (no pagination).
- Child names are not fetched from Nara; imported children are created as "Baby" / "Baby N".

## Roadmap (what's left)

### 1. Make the server work (next)
- [x] `cargo build` + `cargo test` green; `cargo clippy` has one cosmetic warning (nara_csv.rs).
- [x] Run in Docker on the home server (Portainer stack, image built by `docker.yml`).
- [x] Nara CSV import verified on a real export.
- [ ] Nara **account** import dry run on the real account to verify the assumptions above.

### 2. Known server gaps
- [x] **Timer stop race:** `timers::stop` deletes the timer and saves the event in one transaction.
- [x] **Offline/idempotent writes:** clients may supply event/timer ids (`id`, stop's `event_id`);
      offline changes are pushed to `POST /families/{id}/sync` (`src/routes/sync.rs`; last writer
      wins on the device's `changed_at`, deletions final, earlier timer start wins). The app keeps a
      local copy (`app/lib/local/`) and queues changes in `SyncApi` (`app/lib/api/sync_api.dart`).
      Its Dart ports of validation/timers/trends must follow any change to the Rust rules.
      Online too, logging is applied to the local copy first (instant screen) and the same request
      goes to the server in the background, in order (`SyncApi._drain`); a refused one (e.g. timer
      already stopped on another phone) is undone from the server's copy, with a notice.
- [x] **Nara child names:** the CSV import reads the Profile row (name, birth date, sex). The
      account import still creates "Baby" / "Baby N".
- [x] **Nara CSV import** (`/import/nara-csv`, app: Settings → Import from Nara → Export file); verified
      on a real export (2,090 rows → 2,086 events, 4 empty medical rows skipped).
- [x] **Security basics:** login/register rate limits (`src/limiter.rs`, in memory). Password reset
      without email: admins set a new password, or the `set-password` CLI.
- [x] **Data export:** `GET /families/{id}/export.csv` (app: Settings → Export data), in
      the layout the CSV import reads, so it imports back without loss.
- [x] Every time in a response is RFC 3339 (family ones in family tz, account/token ones in UTC).
      Resume/switch drop a closed segment under 1 s (unless it holds the start).
- [x] **OpenAPI spec** (`docs/openapi.yaml`, served at `/api/v1/openapi.yaml`). The app's
      hand-written Dart client (`app/lib/api/`) isn't generated from it yet.
- [x] **Notifications on phones** (optional, Firebase): `src/push.rs` sends a data message per
      timer change to every registered phone of the family; `android/…/Push.kt` shows it as the
      running-timer notification with the app closed. Not tried on real phones yet. Texts are
      made on the server in step with `app/lib/timer_notifications.dart`.
- [x] **Medicine schedules + reminders** (`src/schedule.rs`, `src/reminders.rs`; Dart port
      `app/lib/local/schedule.dart`): lists saved on the child; the summary says when the next dose
      is allowed (every N h after the last dose, or at set daily `times` in the family tz — a dose
      from 2 h before a time counts for it); reminders ("no feed in 3 h", "dose due") show on the app's home strip when due
      (any mode) and are pushed only when Firebase is set up (`state.push`), checked every minute,
      once per entry (`reminders_sent`). App: Home's menu → Medicines and reminders; home strip
      (`_ReminderStrip`, same due rule as `reminders.rs`); early-dose warning in the medicine form.
      Routines (`children.routines`, e.g. a bath): the same schedules for `activity` entries of that
      kind (`routine_key`: case, spaces, `_` ignored); shown on the home strip only when due. Set times
      (medicines and routines) can be limited to `weekdays` (1 = Monday) or `every_days` N (from the
      day of the last entry).
- [x] **Baby book** (the Firsts card's Book button; tapping the card adds a memory; `app/lib/screens/baby_book.dart`): milestones as a
      scrapbook with one photo each (`/events/{id}/photo`, table `event_photos`; events carry
      `photo_version`), built-in ideas of firsts plus custom ones. For a printed book later, the app also
      sends a full-size copy (≤ 3600 px JPEG; `PUT /events/{id}/photo/print`, ≤ 25 MB; events carry
      `photo_print`) after the 1600 px photo; a new photo drops it. Server mode: only on the server
      (queued in `LocalStore.printUploads` while offline, forgotten on the device once sent) and in the
      Drive backup (`-print-` files). Serverless: only on the phone that picked it (`photoCache` `p-<id>`,
      not synced, not in its Drive backup yet). Serverless: `LocalStore.eventPhotos`
      (saved apart, clocks `ep:<id>`), Drive sync sends each photo once as `photo-<id>-<version>.bin`.
      Server mode keeps every photo on the device for offline viewing (`LocalStore.photoCache`: files on
      Android, IndexedDB on the web; filled by `AppState.keepPhotos` after each sync) and queues photos
      set or removed offline in `LocalStore.photoUploads` (`SyncApi._pushPhotos`, after the entries).
      Teeth chart (`app/lib/screens/teeth_chart.dart`): milestones with `tooth` = A–T (A–J upper, the
      baby's right to left; K–T lower, left to right); only "First tooth" shows as a memory card.
      Chapters (About your family, Waiting for you, Hello world, Firsts, Growing up, Celebrations) live in the app
      (`BookChapter`); a milestone's `chapter` is any short id to the server (the app always saves it; one
      without follows its idea, else Waiting for you before the birth date, else Firsts). The book's own pages
      are texts on the child (`book`, replaced whole by `PATCH /children/{id}`; CSV `[Profile] Book`).
      "Banana for scale": repeatable milestones shown as a monthly photo strip.
      Book pages (`book_pages.dart`): family tree, "Who do you look like?" (each parent's baby photo beside the baby's, `look_*` texts and photo keys), the day you were born (moon, zodiac), birth story,
      name, the world, growth by month, a letter for later. "Diary" milestones (Growing up) start
      with the past week's schedule (`scheduleLines`); "Our home" shows how long you lived there.
      Family tree (`app/lib/family_tree.dart` model, `screens/family_tree_page.dart` view, a `part` of
      `book_pages.dart`): ancestors numbered the genealogists' way (baby 1, n's parents 2n and 2n+1, no
      end); 2–15 keep their old keys (`tree_parent_1`, `tree_gp_1a`, `tree_ggp_1a_1`), 16 on are
      `tree_a<n>`; anyone's brothers and sisters `tree_s<n>_<i>`; roles in `<key>_role` (mother/father,
      sister/brother; an ancestor without one: 2n father, 2n+1 mother). Old `tree_ggp_1a` two-line texts and
      `tree_siblings` are moved by `migrateTree` on save. Tapping someone flies the camera to them
      (van Wijk smooth zoom), grows their photo, then re-roots the tree on them (their ancestors unfold);
      the page shows 3 generations above the root, full screen as many as fit at a readable size.
      Book pages' photos (family tree faces): `PUT/GET/DELETE /children/{id}/book-photos/{key}` (table
      `book_photos`, any key like the `book` texts, 300 per child (the book itself: 400 keys); children carry `book_photos` key → version).
      Serverless: `LocalStore.bookPhotos` ("child/key", clocks `bp:`), sent with the snapshot; the
      child's `book_photos` follows the records (`syncBookPhotos`). Server-mode Drive backup keeps them.
      Bottom tabs: Home, Timeline, Calendar, Trends, Book; Medicines and reminders, Family and Settings open from Home's menu button (top right; the baby's photo is top left).
- [x] **Google Drive backup in server mode** (`app/lib/local/server_backup.dart`): the Android app
      saves each family's CSV export, a JSON of what the CSV leaves out (time zone, day hours,
      medicines, reminders, book pages, profile pictures) and the book's photos to the app's Drive
      folder daily once turned on; Settings → Restore from Google Drive (or setup) brings it back on any
      server or without one. Photos find their entries through the import's `ids` (source id →
      event id; events carry `source_id`). Needs the same Google OAuth client as serverless Drive.
- [x] **MCP server for assistants** (`src/mcp.rs`, `src/oauth.rs`, `tests/mcp.rs`): add
      `https://<server>/mcp` as a custom connector in Claude to log by chat or voice. Not yet
      tried with claude.ai against the real server.
- [x] **Baby monitor** (`src/monitor.rs`, `tests/monitor.rs`; app `app/lib/monitor/`, `screens/monitor.dart`,
      Home's menu): one phone is the camera, others watch. WebRTC (`flutter_webrtc`) phone to phone; the server
      only relays signalling through in-memory inboxes (`/families/{id}/monitor/peers/{peer}`, SSE + POST;
      nothing stored), lists a camera while its inbox is open, hands out `NESTLING_ICE_SERVERS`. Away from home: a TURN relay built in
      (`src/turn.rs`, crate `turn` from webrtc-rs; TURN REST passwords from a secret made at start; relays at the
      server's own address, nothing published). Owner wants **no port, DNS name or proxy rule**: the relay is on by
      default and reached only through the WebSocket `GET /monitor/relay` (TURN over TCP in binary messages; `StreamConn`
      frames it for the UDP-only server); the Android app's `RelayBridge` (`app/lib/monitor/relay_bridge*.dart`) gives
      libwebrtc `turn:127.0.0.1:<port>?transport=tcp` and carries each connection in a WebSocket. Browsers can't, so
      the owner chose: **no baby monitor in the web app** (menu entry hidden with `kIsWeb`); the TURN-port options
      (Traefik TLS, UDP with forwarded ports) were dropped. Server mode
      only (serverless says it needs a server). Tested in two headless Chromiums with fake media (before it became Android only); not yet
      on real phones (Android camera/mic permissions, speakerphone, screen kept on with `wakelock_plus`).
- [ ] Home Assistant integration (HACS, `jfchenier/nestling-homeassistant`): logging actions, timers, sensors; in progress.
- Note: SSE behind a reverse proxy needs response buffering disabled (the stream sends `X-Accel-Buffering: no`,
  which covers nginx). The app reconnects after 40 s without the 15 s `ping`, on resume, and reloads on reconnect.

### 3. App (Flutter, `app/`) — web served by the server via `NESTLING_WEB_DIR`
- [x] Nara-like home: big buttons, "time since" cards, live timers, today's totals, latest entries.
- [x] Timeline with edit/delete; forms for every event type; metric/imperial display.
- [x] Trends (7/14/30 days): averages + daily charts.
- [x] Calendar tab: week grid (days × 00–24), a bar per entry, filters, tap to edit.
- [x] Sign-in, onboarding, family invites, child switcher, settings, Nara import screen.
- [x] Live updates via `/families/{id}/stream`; installable PWA (manifest, icons).
- [x] Layout after the owner's Nara screenshots; original palette; light + dark themes.
- [x] GitHub Actions: CI (`ci.yml`), Docker image (`docker.yml`) and tag-triggered APK release
      (`release.yml`), all running.
- [x] On GitHub; releases v0.1.0 to v0.2.1.
- [x] Settings → About (`app/lib/screens/about.dart`): app version from `--dart-define=NESTLING_VERSION`
      (set by `release.yml` and the Docker image; empty = development build), the server's from
      `GET /auth/setup` (`NESTLING_VERSION` at build time, else Cargo's), source link, licenses.
- [ ] Check the Android signing-key secrets are set (they were lost when the repo was recreated;
      without them release APKs are debug-signed and can't update an installed copy).
- [x] **App updates** (`app/lib/update/`, `AppUpdate.kt`): Android release builds check GitHub's latest
      release (every 12 h at most; Settings → About → Check for updates), download the APK, check it
      against `SHA256SUMS.txt` and open Android's installer; the web app offers a reload when the
      server's version (`/auth/setup`) differs from its own. Not yet tried on a real phone.
- [x] Application id `io.github.jfchenier.nestling` (was `org.nestling.nestling` until 0.8.x; a different app to Android).

### 4. Native mobile app (Android first, same Flutter codebase)
- [x] Offline logging + `/sync`.
- [x] Serverless mode (no server): data on the phone, QR pairing + encrypted Wi-Fi sync between
      phones (only changes since the other phone's last sync, last writer wins per record), sync
      through Google Drive for phones that are apart (each phone writes to a folder of its own,
      shared by link, and reads the others' with an API key; family `drive_folders`), daily Google
      Drive backup (app folder). Only per-app scopes (`drive.file`, `drive.appdata`): no restricted
      scope, so no Google security assessment. Drive needs a Google OAuth client
      (`--dart-define=GOOGLE_SERVER_CLIENT_ID`, sync also `GOOGLE_API_KEY`, see app/README.md) — not
      set up yet. Not yet tried on real phones. The Nara CSV import runs on the phone (`app/lib/local/nara_csv.dart`, a port
      of `src/nara_csv.rs`: keep both in step); the Nara account import still needs a server.
- [ ] Home-screen widgets.
- [ ] Distribution: Play Store vs sideloading (undecided).
