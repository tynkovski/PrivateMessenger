# PrivateMessenger

Backend for a private messenger built on the **opaque-server E2EE** model:
clients encrypt everything end-to-end, the server stores and forwards ciphertext
plus routing metadata only. The server never holds private keys and cannot read
messages.

Rust workspace: `axum` + `sqlx`, SQLite or PostgreSQL, REST + WebSocket, JWT
sessions, file uploads, avatars, TURN credentials, and E2EE key/sender-key
distribution endpoints.

## What is implemented

| Area | Status |
|---|---|
| Auth | register, login, refresh rotation, logout, session list/revoke |
| Users | profile, bio, 6 privacy flags, block/unblock, search, account deletion |
| Chats | 1:1 (many chats per pair), groups, channels, roles, add/remove, leave, ownership transfer |
| Channels | broadcasts (owner/admin post), public `@username` join, subscriber comments, threaded posts |
| Guilds | Discord-style servers: named text channels (backed by group chats) and voice channels (roster + WS signalling) |
| Mutes | per-member mutes in groups/channels and guild-wide text mutes, nullable expiry; self/server voice mute |
| Guild moderation | kick, ban/unban with nullable expiry and re-entry blocking; voice mute and deafen |
| Messages | bulk create (idempotent via `client_id`), edit, delete, reply, pin, post replies, comments, cursors |
| Reactions | exactly 16 emoji, `❤️` normalised to `❤` |
| Files | streaming upload with size limits, authorized download |
| Avatars | gallery (≤ 20), 512×512 JPEG normalisation |
| Realtime | WebSocket hub, chat broadcast, typing, call signalling relay |
| E2EE | device keys, signed + PQXDH Kyber prekeys (Kyber optional), one-time prekeys (popped on use), sender keys, pending queue + per-device ack |
| Calls | coturn REST credentials (HMAC-SHA1) |
| Moderation | app admins, suspension, bootstrap admin |
| Ops | SQLite + PostgreSQL migrations, TLS (self-signed generation or your certs), Docker, systemd, capability document |

Not implemented yet: HTTP/3 listener, gRPC adapter, and push notifications
(FCM/APNs). This opaque-server model needs no server-side crypto, so the
`crypto` crate only validates key **shapes** — actual PQXDH / Double Ratchet /
sender keys live on clients. A reference console client that performs real
Signal Protocol encryption with `libsignal` lives in a **separate
`messenger-client` repository** (not part of this backend repo); it also drives
an end-to-end smoke test against this server.

## Requirements

- Rust 1.88+ (edition 2024)
- A C toolchain for `aws-lc-rs` and bundled SQLite (`build-essential`, `cmake`, `clang`)
- The optional console client (separate `messenger-client` repository)
  additionally needs `protoc` (libsignal generates protobuf bindings at build
  time); see its README.

## Quick start (local)

```sh
export SECRET_KEY="$(openssl rand -base64 48)"
export DATABASE_URL="sqlite://data/messenger.db"
cargo run -p messenger-server -- serve
```

The server creates `data/`, applies migrations automatically, and listens on
`0.0.0.0:30300` (override with `HOST`/`PORT`). The schema is a single
`migrations/<dialect>/0001_init.sql`; if an older development database exists,
delete it (or drop `_sqlx_migrations`) so the current schema is applied cleanly.

```sh
curl -s http://127.0.0.1:30300/health
curl -s -X POST http://127.0.0.1:30300/v1/auth/register \
  -H 'content-type: application/json' \
  -d '{"username":"alice","password":"correct horse battery"}'
```

CLI:

```sh
messenger serve                 # run the server (migrations included)
messenger migrate               # apply migrations and exit
messenger gen-certs --dir data/certs --hosts localhost,192.168.1.10
messenger gc                    # remove orphaned uploads and stale rows
```

## Docker

```sh
cp .env.example .env
# edit SECRET_KEY and DEFAULT_ADMIN_PASSWORD
docker compose up -d --build
curl http://127.0.0.1:30300/health
```

Data lives in `./data` (`messenger.db`, `uploads/`, `certs/`).

### PostgreSQL

```sh
# in .env
DATABASE_URL=postgres://messenger:change-me@postgres:5432/messenger
PG_PASSWORD=change-me
```

```sh
docker compose --profile postgres up -d --build
```

### TURN

```sh
# in .env
TURN_URLS=turn:example.org:3478?transport=udp,turn:example.org:3478?transport=tcp
TURN_SECRET=shared-secret
```

```sh
docker compose --profile turn up -d
```

The server exposes `/v1/calls/turn-credentials`; if `TURN_SECRET`/`TURN_URLS`
are empty it answers `503` and the capability document reports `turn.enabled=false`.

## TLS

Two options:

1. **Terminate TLS in a reverse proxy** (recommended). Keep `TLS=false` and put
   nginx/Caddy in front. Set `TRUSTED_PROXIES` to the proxy CIDRs so
   `X-Forwarded-For` is honoured.
2. **Native TLS**: set `TLS=true`. On first start the server generates a
   self-signed certificate in `CERT_DIR` (SAN: `localhost`, `127.0.0.1`, `::1`,
   plus `HOST`/`HOSTNAME` when they are DNS names). For production, put your own
   `cert.pem` and `key.pem` there or run `messenger gen-certs`.

## systemd

```sh
install -m 0755 target/release/messenger /usr/local/bin/messenger
install -d /etc/messenger
install -m 0600 .env.example /etc/messenger/env   # then edit it
# DATABASE_URL=sqlite:///var/lib/messenger/messenger.db
# UPLOAD_DIR=/var/lib/messenger/uploads
# CERT_DIR=/var/lib/messenger/certs
install -m 0644 deploy/messenger.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now messenger
```

`StateDirectory=messenger` creates `/var/lib/messenger` for the dynamic user.

## API

See [docs/api.md](docs/api.md) for every endpoint, the WebSocket frame format,
and the E2EE flow. Quick map:

- `GET /.well-known/messenger` — transports, limits, padding buckets, reactions
- `POST /v1/auth/{register,login,refresh}` — tokens and device binding
- `/v1/users/*`, `/v1/chats/*`, `/v1/messages/*`, `/v1/files/*`
- `/v1/channels/{username}` and `/v1/channels/{username}/join` — public channels
- `/v1/chats/{id}/messages/{post_id}/comments` — channel comments
- `/v1/guilds/*` — Discord-style servers with named text and voice channels
- `/v1/e2ee/*` — prekeys, bundles, sender keys, pending queue
- `/v1/sealed/*` — anonymous sealed-sender delivery (access key, certificates, queue)
- `GET /v1/calls/turn-credentials` — TURN REST credentials (when configured)
- `POST /v1/ws/ticket` + `GET /v1/ws?ticket=...` — realtime events
- `/v1/admin/*` — app admins only

Errors are always:

```json
{"error":{"code":"not_found","message":"chat not found"}}
```

## Channels

Channels are Telegram-style broadcast chats built on the same membership, role
and E2EE envelope model as groups:

- **Roles:** `owner`/`admin` create posts; `moderator` moderates (deletes)
  comments and pins posts; `member` is a subscriber that reads, reacts and —
  when `comments_enabled` is on — comments.
- **Public channels** have a unique `@username`, are discoverable with
  `GET /v1/channels/{username}` and joinable with
  `POST /v1/channels/{username}/join`. Private channels omit the username and
  are joined by an admin adding subscribers.
- **Posts** are top-level messages; a post may reply to another post
  (`reply_to`). **Comments** are messages with `comment_on = <post_id>` and may
  reply to other comments in the same thread. Reactions work on both.
- The post feed (`GET /v1/chats/{id}/messages`) excludes comments and reports
  `comment_count`; comments are served by
  `/v1/chats/{id}/messages/{post_id}/comments`.
- Because the server is an opaque E2EE relay, subscribers see only content
  created after they joined (no ciphertext envelopes exist for older history).

## Guilds (Discord-style)

Guilds are servers that contain **named channels** of two kinds:

- **Text channels** — backed by a normal group chat (reusing messages,
  reactions, pins and E2EE); the channel exposes its `chat_id`. These backing
  chats are hidden from `GET /v1/chats` and managed only through the guild API.
- **Voice channels** — ephemeral in-memory rosters. `POST .../voice/join`
  returns the current participants plus TURN credentials (when configured) and
  broadcasts `voice.joined`; leaving broadcasts `voice.left`. Media is WebRTC and
  signalling uses the existing WS `call.*` relay, now allowed for shared-guild
  members as well as shared chats.

Guild roles reuse `owner`/`admin`/`moderator`/`member`; owner/admin manage
channels and members, only the owner changes roles, transfers ownership or
deletes the guild. Roles are mirrored onto every text channel's backing chat.

**Mutes** are per-member with a nullable `expires_at`: `null` means indefinite,
a timestamp means muted until then. The owner/admin/moderator hierarchy applies
(you can only mute lower-ranked members, and never yourself). Group and channel
mutes block sending messages/comments, editing, adding reactions and typing;
guild mutes are mirrored onto every backing text channel. Voice has a separate
ephemeral mute (self-mute, or server-mute by a moderator+). Expired mutes are
ignored at request time and `messenger gc` clears stale rows.

**Kicks and bans.** Admins/owners can kick a member (no ban) or ban them. A ban
lives in `guild_bans` with a nullable `expires_at` (`null` = indefinite) and
blocks re-entry via `POST /v1/guilds/{id}/members` until it is lifted or
expires; `DELETE .../bans/{user_id}` unbans. Admins cannot ban/kick admins and
the owner is protected. **Voice** also supports deafen (incoming audio) in
addition to mute: self or server-controlled by a moderator+, independent of
the text mute.

## Tests

```sh
cargo test --workspace          # unit + API tests on SQLite
bash scripts/smoke.sh           # real binary: HTTP, uploads, E2EE, WS, TLS
TEST_DATABASE_URL=postgres://... cargo test -p messenger-store --test postgres
```

The real-libsignal client e2e (`A↔B`) lives in the separate `messenger-client`
repository: `SERVER_DIR=<this-repo> bash scripts/smoke.sh` there.

## Security status

This is a backend MVP, not an audited product.

- **The server does not implement E2EE; it is an opaque relay.** Actual
  encryption is performed by clients. The reference console client (a separate
  `messenger-client` repository) uses real `libsignal` (PQXDH + Double Ratchet);
  the server stores whatever opaque ciphertext it is given.
- TLS is **off by default**. Run behind a TLS reverse proxy or set `TLS=true`.
  The server warns when `HOST` is not loopback and TLS is disabled. Docker
  Compose binds to `127.0.0.1` by default.
- Passwords use Argon2id; refresh tokens are stored only as SHA-256 hashes.
- Access tokens are bound to a session and a device; revocation is checked on
  every request, and revoking/logging out/suspending closes live WebSockets.
- WebSocket handshakes use one-time tickets (`POST /v1/ws/ticket`), so access
  tokens do not appear in URLs or proxy logs. The `Authorization` header is
  still accepted for non-browser clients.
- Message bodies are opaque; the server validates size and envelope shape only.
- File access requires chat membership; avatars honour the owner's privacy flag.
  Uploads have a per-user rate limit and storage quota, and `messenger gc`
  removes files that are no longer referenced.
- Prekeys are rate-limited per requester/target (default 30/hour) to bound
  one-time-prekey exhaustion, and one-time prekeys are popped atomically so two
  requests never receive the same key. Device key endpoints require a shared
  chat, and sender keys are bound to the requesting session's device.
- Refresh tokens are rotated atomically (compare-and-swap); replaying a
  rotated-away token, or racing two refreshes with the same token, revokes the
  whole session (reuse detection).
- The bootstrap admin is only created when the account is absent; an existing
  account is never silently promoted unless `BOOTSTRAP_FORCE_PROMOTE=true` is
  set explicitly. `ADMIN_USERNAMES` entries are **reserved** names, not
  auto-promotions: `/v1/auth/register` rejects them, and admin rights are granted
  only via the bootstrap account or `PUT /v1/admin/users/{id}/admin`. Deleting a
  user keeps their login reserved.
- New group members see only messages created after they joined; reactions,
  pins, replies, ack, edit and delete on older messages return `404`.
- Blocking prevents both direct chats and adding a user to a group.
- WebSocket connections are bounded (per user and globally), use a bounded
  send queue (slow clients are disconnected), and enforce an idle timeout and
  an inbound frame rate limit.
- On Unix, the SQLite database, uploads and TLS private key are created with
  restrictive permissions (0600/0700).
- Sealed sender (Signal-style anonymous delivery) is implemented server-side:
  opaque envelopes are queued per recipient device with no sender or chat
  metadata, authorised by a hashed unidentified access key, and validated by
  recipients through an Ed25519 sender-certificate chain. See
  [docs/api.md](docs/api.md#sealed-sender).
- Sealed delivery is bounded per recipient device
  (`MAX_SEALED_PENDING_PER_DEVICE`) and acknowledgements are rate-limited, so
  an anonymous sender cannot exhaust a recipient's storage.
- `/v1/auth/*` requests are body-capped and rate-limited per account as well as
  per IP, which also bounds distributed password guessing against one username.
- Multi-device delivery: every message carries a separate ciphertext per
  recipient device (`envelopes` in the message API). History, pending queue and
  acknowledgements are resolved per device, and WebSocket frames are delivered
  only to the addressed device. See [docs/api.md](docs/api.md#messages).

Known limitations (not yet fixed):

- On the **authenticated chat API** the server sees routing metadata: sender,
  chat, timestamps, sizes, IP. The **sealed-sender** path hides sender and chat
  from the relay, but the destination, timing, sizes and IP are still visible.
- User IDs are sequential, so resources are enumerable by an authenticated user.
- Rate limits are in-memory and per-instance; sealed delivery is rate-limited by
  client IP (the sender identity is not available).
- Identity-key changes are not pinned; clients must verify safety numbers.
- Sealed delivery is not subscribed to server-side block lists or membership:
  recipients must validate the sender certificate and filter client-side.
- No third-party audit or fuzzing yet. CI runs `cargo test`, `cargo clippy`
  and `rustsec/audit-check` (`cargo-audit`); push and password change/2FA are
  still out of scope.

The reference client uses `libsignal`, but do not describe this deployment as
"Signal-level" until the full stack has been audited.

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
