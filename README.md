# Nestling

**A self-hosted baby tracker for the whole family.** Log feeds, sleep, diapers, pumping, growth
and health from any phone, see what the other caregivers logged a second later, keep a baby book
of photos and firsts, and keep every record on your own hardware.

Nestling is two parts that ship together:

- **The app** — a Flutter app for the web (installable as a PWA) and Android, built for one-handed
  use at 3 a.m.
- **The server** — a small Rust service with one SQLite file that stores everything, keeps
  caregivers in sync and serves the web app.

| Home | Live timer | Calendar | Trends | Baby book |
|---|---|---|---|---|
| <img src="docs/screenshots/home-light.png" width="160" alt="Home: today's totals and a card per activity"> | <img src="docs/screenshots/timer-light.png" width="160" alt="Breastfeeding timer with left and right sides"> | <img src="docs/screenshots/calendar-dark.png" width="160" alt="Calendar: a column per day with a bar per entry"> | <img src="docs/screenshots/trends-light.png" width="160" alt="Trends: daily averages and charts"> | <img src="docs/screenshots/book-light.png" width="160" alt="Baby book: the day you were born, in the Hello, world chapter"> |

## The app

One codebase ([`app/`](app/README.md)) for the browser and Android.

- **Home at a glance.** Today's totals (feeds with breast/bottle split, night sleep and naps,
  wet/dirty diapers) and a card per activity: time since the last one and what matters next
  ("last side: left", "awake 1h 20m", "130 mL pumped"). Tap a card to log.
- **Live timers.** Breastfeeding (left/right, switch, pause), sleep and pumping. Start on one phone,
  switch sides on the other. Correct the start time or any side's duration with a pencil; close the
  screen and the timer keeps running (on Android, a notification shows it with a live clock). The
  breastfeeding timer marks the side the last feed ended on, and **Continue** on a saved feed, pump
  or sleep picks it back up as a running timer.
- **Quick forms** for bottles, solids, diapers (color, consistency, rash, blowout), potty trips,
  growth, temperature, medicine, vaccines and routines. Medicines, activities and
  foods are picked from your baby's past entries first, then a list of common ones, or typed in.
- **Timeline** of everything, grouped by day and filterable; tap any entry to edit it. A summary counts each type for today or the last 24 hours.
- **Calendar** with a column per day and a bar per entry: scroll back through weeks to see sleep
  and feeding patterns.
- **Growth charts**: weight, length and head size on the WHO percentile curves (birth to 24
  months), with each measurement's percentile.
- **Trends** over 7, 14 or 30 days: feeds per day, feed interval, sleep and naps, wake windows,
  diapers and potty trips, bottle and pumping volumes, each with the change since the period
  before, a day/night split (your family's daytime hours) and daily charts.
- **Baby book.** A scrapbook of photos and memories in five chapters: *Waiting for you* (ultrasounds
  and belly photos, "22 weeks along" from the due date), *Hello, world* (the day you were born,
  with the moon that night; your name; the world you were born into), *Firsts* (grouped by age),
  *Growing up* (a teeth chart, a monthly "banana for scale" photo strip, growth month by month)
  and *Celebrations*. About 50 built-in ideas to pick from, or anything of your own; one photo per
  memory, shrunk on the phone before it's sent. Open it from the Book tab; tap the Firsts card to
  add a memory.
- **Medicines and reminders** (the bell on Home): medicine schedules that say when the next dose is
  allowed, and reminders like "no feed in 3 hours", on the home screen and, with notifications
  set up, on the phones.
- **Baby monitor** (Home's menu): leave one phone near the baby as the camera and watch and listen
  from another phone of the family, with a sound meter and a dimmed screen for the night (or sound
  only). Picture and sound go straight from phone to phone; nothing is recorded or kept.
- **Family sharing.** Several babies (each with a profile picture) and caregivers per family;
  changes appear on every device within a second.
- **Yours to adjust.** Light and dark themes (or follow the system), metric or imperial units,
  °C or °F, 24- or 12-hour clock; bottle and pump amounts can be typed in mL or oz either way.

## The server

A single Rust binary ([`src/`](src)) with an SQLite file — happy on a NAS, a Raspberry Pi or next
to Home Assistant.

- **Accounts.** The first account is the admin; admins create the other accounts (no public
  sign-up). Repeated wrong passwords are slowed down (per account and per address).
- **Families.** Any number of families, caregivers and children; invite codes to share a family.
- **JSON API** ([`docs/API.md`](docs/API.md), with an OpenAPI description in
  [`docs/openapi.yaml`](docs/openapi.yaml) for generating clients). Metric units everywhere (mL, g,
  cm, °C, seconds), times as `"now"`, local time or RFC 3339, one call per action.
- **Shared timers** stored on the server, so every caregiver sees the same running clock.
- **Live updates** over Server-Sent Events, plus `/sync` for clients that work offline: changes
  logged without a connection are pushed later and settled per record (newest change wins).
- **Daily statistics** (day/night split, naps, feed intervals) computed on the server, so every
  client shows the same numbers.
- **History import** from a previous tracker's CSV export, with a preview before anything is saved,
  and **CSV export** of everything in the same layout (it imports back without losing anything).
- **Home Assistant friendly.** Long-lived API tokens and a `/summary` endpoint for REST sensors.
- **Serves the web app** at `/`, so one container is the whole install.

```
 phones / browsers ──HTTPS──▶ reverse proxy ──▶ nestling (Rust) ──▶ nestling.db (SQLite)
   Flutter app                                    ├─ /           web app
   (web, Android)                                 ├─ /api/v1     JSON API + live updates
                                                  └─ /health
```

## Getting started

### 1. Run the server

```bash
git clone https://github.com/jfchenier/nestling && cd nestling
docker compose up -d --build
```

Or use the prebuilt image `ghcr.io/jfchenier/nestling:latest` (see
[Deploy with Portainer](#deploy-with-portainer)). The web app is now at `http://<your-server>:8080/`.

### 2. Create the admin account

Open the web app. A new server asks for its **admin account** first. Then create your family and
add your baby.

### 3. Add the other caregivers

As the admin, go to **Settings → Users → Add user**: name, email and a starting password, optionally
added straight to your family. They sign in and can change the password under Settings → Account.
(Someone who already has an account on the server can join with an invite code from
**Family → Invite a caregiver**.)

### 4. Put it on your phones

- **Any phone:** open the web app and choose **Add to Home screen** / **Install app**.
- **Android:** install the APK (see [`app/README.md`](app/README.md#android-app)) and enter your
  server's address on the sign-in screen.

Use HTTPS (Caddy, Traefik, Nginx Proxy Manager, Tailscale…) before opening it to the internet.

## Configuration

| Variable | Default | |
|---|---|---|
| `NESTLING_DATABASE_URL` | `sqlite://nestling.db` (`sqlite:///data/nestling.db` in Docker) | SQLite file |
| `NESTLING_BIND` | `0.0.0.0:8080` | Listen address |
| `NESTLING_WEB_DIR` | unset (`/web` in Docker) | Folder with the web app to serve at `/` |
| `NESTLING_OPEN_REGISTRATION` | `false` | Let anyone create an account (normally only admins do) |
| `NESTLING_FCM_CREDENTIALS` | unset | Firebase service-account key (JSON file) for [notifications on phones](#notifications-on-phones) |
| `NESTLING_FCM_APP_ID`, `NESTLING_FCM_API_KEY` | unset | The Firebase Android app's App ID and API key (same section) |
| `NESTLING_PUBLIC_URL` | unset | The server's public address (e.g. `https://nestling.example.com`) for [assistants](#claude-and-other-assistants); without it the proxy's `X-Forwarded-Proto` / `X-Forwarded-Host` are used |
| `NESTLING_OIDC_ISSUER`, `NESTLING_OIDC_CLIENT_ID` | unset | Turn on [single sign-on](#single-sign-on-pocket-id) with this OpenID Connect provider and client |
| `NESTLING_OIDC_CLIENT_SECRET` | unset | The client's secret (leave unset for a public client) |
| `NESTLING_OIDC_NAME` | `SSO` | The provider's name on the sign-in button ("Sign in with Pocket ID") |
| `NESTLING_OIDC_SIGNUP` | `false` | Give an account to anyone the provider lets in (normally they need one already, with the same email); with several providers, the default for each one's `…_SIGNUP` |
| `NESTLING_OIDC_SCOPES` | `openid email profile` | Scopes asked for |
| `NESTLING_OIDC_PROVIDERS` | unset | Several providers at once, e.g. `pocketid,google`; each one's settings are `NESTLING_OIDC_POCKETID_ISSUER`, `…_CLIENT_ID`, `…_CLIENT_SECRET`, `…_NAME`, `…_SCOPES`, `…_SIGNUP` |
| `NESTLING_PASSWORD_LOGIN` | `true` | `false` turns off signing in with a password (only when single sign-on is set up) |
| `NESTLING_TURN_PORT` | unset | Turn on the [baby monitor](#baby-monitor)'s built-in relay (TURN, TCP and UDP) on this port, e.g. `3478`, so phones on different networks can watch |
| `NESTLING_TURN_URL` | unset | How phones reach the relay through the reverse proxy, e.g. `turns:turn.example.com:443` (comma-separated for several) |
| `NESTLING_TURN_HOST` | unset | Or: a name or IP that reaches the UDP port from outside (ports forwarded on the router) |
| `NESTLING_TURN_RELAY_PORTS` | `49160-49200` | UDP ports the relays use (forward them only with `NESTLING_TURN_HOST`) |
| `NESTLING_TURN_RELAY_IP` | this server's address (or `NESTLING_TURN_HOST`'s) | The address relays are announced at |
| `NESTLING_ICE_SERVERS` | unset | Other STUN/TURN servers for the baby monitor, as comma-separated URLs (`stun:stun.example.com:3478`) or a JSON list of `{"urls", "username", "credential"}`; with neither these nor the relay, both phones must be on the same network |
| `RUST_LOG` | `nestling=info,tower_http=info` | Log level |

## Running it

### Accounts and recovery

Admins manage accounts under **Settings → Users**: add users (standard or admin), set a new password
for someone who forgot theirs, promote or remove accounts. The server always keeps at least one
admin. If you lock yourself out, run this on the host:

```bash
docker exec <container> nestling set-password me@example.com 'a new password'
docker exec <container> nestling make-admin me@example.com
```

### Single sign-on (Pocket ID)

Optionally, people can sign in through an OpenID Connect provider such as
[Pocket ID](https://pocket-id.org) (Authelia, authentik and Keycloak work the same way). Signing in
with a password keeps working.

1. In Pocket ID, add an OIDC client named Nestling with the callback URL
   `https://nestling.example.com/api/v1/auth/sso/callback` (your server's public address).
2. Give the server its settings and restart it:

   ```yaml
   environment:
     NESTLING_PUBLIC_URL: "https://nestling.example.com"
     NESTLING_OIDC_ISSUER: "https://id.example.com"   # Pocket ID's address
     NESTLING_OIDC_CLIENT_ID: "…"
     NESTLING_OIDC_CLIENT_SECRET: "…"
     NESTLING_OIDC_NAME: "Pocket ID"
   ```

3. The app's sign-in screen shows **Sign in with Pocket ID**.

Several providers can be offered side by side, each with its own button, all with the same
callback URL:

```yaml
environment:
  NESTLING_OIDC_PROVIDERS: "pocketid,google"
  NESTLING_OIDC_POCKETID_ISSUER: "https://id.example.com"
  NESTLING_OIDC_POCKETID_CLIENT_ID: "…"
  NESTLING_OIDC_POCKETID_CLIENT_SECRET: "…"
  NESTLING_OIDC_POCKETID_NAME: "Pocket ID"
  NESTLING_OIDC_GOOGLE_ISSUER: "https://accounts.google.com"
  NESTLING_OIDC_GOOGLE_CLIENT_ID: "…"
  NESTLING_OIDC_GOOGLE_CLIENT_SECRET: "…"
  NESTLING_OIDC_GOOGLE_NAME: "Google"
```

To allow single sign-on only, add `NESTLING_PASSWORD_LOGIN: "false"`: the app then shows only the
provider buttons, passwords neither sign in nor sign up, admins add accounts without one, and the page
that connects an assistant signs in with the providers too. (If your provider is down, set it back
to `true` to sign in with a password; accounts made through SSO need one set first with
`nestling set-password`.)

The first time, the provider's account is linked to the Nestling account with the same email (the
provider must say the email is verified); after that it stays linked even if the email changes.
Someone without a Nestling account is refused: an admin adds them under **Settings → Users** with
that email (the password can be left empty), or set `NESTLING_OIDC_SIGNUP=true` to let in everyone the provider
allows (Pocket ID can limit a client to some user groups). With several providers, sign-up can be set
for each one: `NESTLING_OIDC_POCKETID_SIGNUP: "true"` and `NESTLING_OIDC_GOOGLE_SIGNUP: "false"` give
an account to anyone with a Pocket ID account, while Google only signs in people who already have
one. A provider without its own `…_SIGNUP` follows `NESTLING_OIDC_SIGNUP`. On a new server, the first person to sign
in with SSO becomes the admin. Accounts made through SSO have no password; an admin can give them
one.

### Backups

Everything, baby book photos included, is in one file, `nestling.db`, in the `nestling-data` volume:

```bash
docker compose stop
docker run --rm -v nestling_nestling-data:/data -v "$PWD":/backup debian cp /data/nestling.db /backup/
docker compose start
```

### Deploy with Portainer

Every push to `main` publishes `ghcr.io/jfchenier/nestling:latest` (version tags add `:0.2.0`-style
tags). In Portainer: **Stacks → Add stack → Web editor**, paste
[`deploy/portainer-stack.yml`](deploy/portainer-stack.yml) (port 8383 → 8080, data in the
`nestling-data` volume) and deploy. To update, **Pull and redeploy** the stack.

### Behind a reverse proxy

Point your proxy host (e.g. `nestling.example.com`) at `http://<server>:8383`. Live updates use
Server-Sent Events, so turn off response buffering for them. With Nginx (or Nginx Proxy Manager →
Advanced):

```nginx
location /api/v1/families/ {
    proxy_pass http://<server>:8383;
    proxy_http_version 1.1;
    proxy_set_header Connection "";
    proxy_buffering off;
    proxy_cache off;
    proxy_read_timeout 1h;
}
```

The server sends a keep-alive every 15 s, so idle timeouts (Cloudflare's included) don't cut the
stream, and an `X-Accel-Buffering: no` header, which turns buffering off in Nginx by itself. Don't let the proxy cache the web app's files: the server already sends the right cache
headers, and every release gets new file URLs.

### Notifications on phones

Optional. With it, when a caregiver starts, pauses or stops a timer, the other caregivers' Android
phones show it in their notifications (with the live clock) even while the app is closed. Without
it, they see it as soon as they open the app. It also sends **reminders** ("no feed in 3 h",
"next dose of Tylenol can be given now") to the phones; they are set per baby with the bell on Home (Medicines
and reminders), and without notifications they only show on the app's home screen. It goes through Google's Firebase Cloud Messaging,
in a free Firebase project of your own:

1. At [console.firebase.google.com](https://console.firebase.google.com), create a project
   (Google Analytics isn't needed).
2. **Add app → Android**, package name `io.github.jfchenier.nestling`. Skip the `google-services.json`
   and SDK steps. In **Project settings → General**, under the Android app, copy the **App ID**
   (`1:…:android:…`) into `NESTLING_FCM_APP_ID`, and the **Web API key** into
   `NESTLING_FCM_API_KEY`.
3. **Project settings → Service accounts → Generate new private key**. Put the JSON file where the
   container can read it (e.g. in the data volume as `/data/firebase.json`) and set
   `NESTLING_FCM_CREDENTIALS=/data/firebase.json`. Keep this file private.
4. Restart the server. The log says `notifications to phones are on`; each phone registers the next
   time the app opens (and asks to allow notifications).

The messages carry the timer's or reminder's text (e.g. "Léa · Sleeping", "Léa · Vitamin D")
through Google's servers; nothing else leaves your server.

### Baby monitor

The phones send picture and sound to each other directly (WebRTC); the server introduces them and
never keeps the video. On the same Wi-Fi nothing needs setting up.

**Away from home** (the watching phone on mobile data, say), the phones go through a relay (TURN)
built into Nestling, reached through your reverse proxy on 443: **no port to open**. The proxy ends
TLS for a name of its own (TURN isn't HTTP, so it can't share the web app's name) and passes the
stream to Nestling's TURN port inside Docker. With Traefik:

```yaml
services:
  nestling:
    image: ghcr.io/jfchenier/nestling:latest
    environment:
      NESTLING_TURN_PORT: "3478"
      NESTLING_TURN_URL: "turns:turn.example.com:443"
    labels:
      - traefik.enable=true
      # the web app, as before
      - traefik.http.routers.nestling.rule=Host(`nestling.example.com`)
      - traefik.http.routers.nestling.entrypoints=websecure
      - traefik.http.routers.nestling.tls.certresolver=letsencrypt
      - traefik.http.routers.nestling.service=nestling
      - traefik.http.services.nestling.loadbalancer.server.port=8080
      # the baby monitor's relay: TLS ends at Traefik, TURN goes on to port 3478
      - traefik.tcp.routers.nestling-turn.rule=HostSNI(`turn.example.com`)
      - traefik.tcp.routers.nestling-turn.entrypoints=websecure
      - traefik.tcp.routers.nestling-turn.tls.certresolver=letsencrypt
      - traefik.tcp.routers.nestling-turn.service=nestling-turn
      - traefik.tcp.services.nestling-turn.loadbalancer.server.port=3478
```

`turn.example.com` needs a DNS record pointing at your home like the web app's (with Cloudflare: DNS
only, grey cloud, since its proxy only carries web traffic). The phones first try to reach each other
directly and only go through the relay when they can't; the relays themselves stay inside the server
(at its own address, `NESTLING_TURN_RELAY_IP` to choose another), where the phone at home can reach
them. Only signed-in family members get a password for the relay (it changes daily and on every
restart). Nginx Proxy Manager can't share 443 between a web app and a TLS stream by name; give its
stream a port of its own (`turns:turn.example.com:5349`) or use the UDP way below.

The relay can also be reached straight over UDP, a little quicker but with ports to forward: set
`NESTLING_TURN_HOST` to a name that points at home, publish and forward `3478/udp` and
`49160-49200/udp` (`NESTLING_TURN_RELAY_PORTS`); relays are then announced at the home's public
address. You can also give your own STUN/TURN servers (e.g. coturn) in `NESTLING_ICE_SERVERS`.

On the web, the camera and microphone only work over HTTPS (or on `localhost`).
The camera phone has to keep the monitor screen open (Android doesn't let apps in the background
use the camera); dim the screen and keep the phone plugged in.

### Exporting your data

**Settings → Export data** downloads everything for the family as a CSV file (one row
per entry, readable in any spreadsheet). The same file imports back into Nestling.

### Bringing your history over

The import under **Settings** reads the CSV export of your previous tracker app. It shows a preview (date
range, number of records per type, anything skipped) before saving; re-importing the same file
updates entries instead of duplicating them.

### Home Assistant

Create a long-lived token (**Settings → API token**, or `POST /api/v1/me/tokens`) and use
`GET /api/v1/children/{id}/summary` as a REST sensor: time since the last feed, diaper and sleep,
running timers and today's totals.

### Claude and other assistants

The server is also an [MCP](https://modelcontextprotocol.io) server, so you can ask Claude (or any
assistant that takes MCP connectors) to "log a 120 mL bottle", "start a nap" or "when did she last
eat?", from the web, the phone apps or by voice. In Claude: **Settings → Connectors → Add custom
connector**, with the address `https://nestling.example.com/mcp`. Claude opens a Nestling page
where a family owner signs in (and picks the family, if they own several); it then joins the family
as a connected app named after the assistant, so its entries show as logged by "Claude". Remove it
under **Family → Connected apps** to turn it off.

The server must be reachable over HTTPS from the internet (the assistant's servers call it). Behind
a reverse proxy, pass `X-Forwarded-Proto` (most do) or set `NESTLING_PUBLIC_URL`.

## Development

```
app/         Flutter app (web + Android) — see app/README.md
src/         Rust server: routes/ (HTTP API), model.rs (event types), trends.rs (statistics)
migrations/  SQLite schema
tests/       end-to-end API tests
docs/        API reference (API.md, openapi.yaml), screenshots
deploy/      Portainer stack
```

```bash
# Server
cargo run --release                 # http://localhost:8080
cargo test

# App (needs Flutter 3.35+)
cd app && flutter run -d chrome     # enter http://localhost:8080 on the sign-in screen
```

CI (`.github/workflows/`) runs the Rust and Flutter tests on every push, publishes the Docker
image from `main`, and a `v*` tag builds a GitHub Release with the Android APK and the web app.

## Documentation

- [`app/README.md`](app/README.md) — the app: screens, design, building the web app and the APK,
  release signing.
- [`docs/API.md`](docs/API.md) — the server's HTTP API, for scripts and other clients.
- [`docs/openapi.yaml`](docs/openapi.yaml) — the same API as an OpenAPI 3.0 document (also served at
  `/api/v1/openapi.yaml`), for generating client code.

## License

[MIT](LICENSE).
